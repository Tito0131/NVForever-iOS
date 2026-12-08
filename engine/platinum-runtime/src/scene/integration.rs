//! Stage 1.6 A: owner-side committed-frame admission for a read-only legacy
//! adapter. No Bevy dependency, gameplay tick, IO, or platform lifecycle source.
//! The actual engine must call begin before mutation, commit after deferred
//! visual/transform work, and invalidate before travel/restore or lost readiness.
use super::{Record,Header,Extractor,index::{SceneIndex,Change,IndexError},consumer::{Consumer,Error as ConsumerError},dependencies::{Dependencies,Error as DependencyError},staging::{Transaction,Error as StagingError}};
use super::super::{Runtime,WorkTicket,memory::Budget};
use std::sync::atomic::{AtomicU64,Ordering};
static NEXT_BRIDGE:AtomicU64=AtomicU64::new(1);
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Mode{Playing,Menu,Dialogue,Loading}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Blocked,InvalidCapture,NeedsBaseline,Overflow,Source(IndexError),Consumer(ConsumerError),Discovery(super::discovery::Error),Dependency(DependencyError),Staging(StagingError)}
impl From<IndexError> for Error{fn from(e:IndexError)->Self{Self::Source(e)}}
impl From<ConsumerError> for Error{fn from(e:ConsumerError)->Self{Self::Consumer(e)}}
/// An owner-issued observation token, not a simulation tick or worker ticket.
/// Cannot prove the legacy source was sampled at the right schedule boundary.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Capture{bridge:u64,serial:u64,ticket:WorkTicket,mode:Mode}
impl Capture{pub fn sequence(self)->u64{self.serial}pub fn mode(self)->Mode{self.mode}}
/// Read view borrowed from the owner. No source-state bypass or retained stale
/// consumer reference. Rust borrow prevents mutation while this view lives.
pub struct Presentation<'a>{pub capture:Capture,pub header:Header,pub records:&'a[Record]}
/// Preallocate off the frame-critical path on the owning thread. Reuse across
/// world/lifecycle changes; external Runtime is the single generation authority.
/// Full seed/copy is explicit and must be scheduled under a safe cover or budget.
pub struct Bridge{
    source:SceneIndex,extractor:Extractor,consumer:Consumer,
    identity:u64,serial:u64,pending:Option<Capture>,ready:Option<Capture>,
    bound:Option<WorkTicket>,needs_baseline:bool,
}
impl Bridge{
    pub fn new(b:&Budget,capacity:usize,max_changes:usize,slots:usize)->Result<Self,Error>{
        let identity=NEXT_BRIDGE.try_update(Ordering::Relaxed,Ordering::Relaxed,|n|n.checked_add(1)).map_err(|_|Error::Overflow)?;
        let source=SceneIndex::new(b,capacity,max_changes,slots)?;
        let extractor=Extractor::new(b,slots,capacity).map_err(IndexError::from)?;
        let consumer=Consumer::new(b,capacity,max_changes)?;
        Ok(Self{source,extractor,consumer,identity,serial:0,pending:None,ready:None,bound:None,needs_baseline:true})
    }
    /// Immediately hide prior data; no allocation, destruction or new runtime
    /// generation. Owner separately invalidates Runtime before actual travel,
    /// save restoration (including same-cell loads) or lifecycle interruption.
    pub fn invalidate(&mut self){
        self.pending=None;self.ready=None;self.bound=None;self.needs_baseline=true;
        self.consumer.reset();
    }
    /// Begin a frame observation BEFORE gameplay/visual mutation. Loading or
    /// lost source readiness is not an empty scene and cannot publish a frame.
    /// Abandoned captures require fresh full baseline; caller cannot skip an
    /// unknown set of changes. Menu/dialogue do not advance gameplay here.
    pub fn begin(&mut self,rt:&Runtime,mode:Mode,source_ready:bool)->Result<Capture,Error>{
        self.ready=None;
        if self.pending.take().is_some(){self.needs_baseline=true;}
        let Some(ticket)=rt.admit_work()else{self.invalidate();return Err(Error::Blocked);};
        if mode==Mode::Loading||!source_ready{self.invalidate();return Err(Error::Blocked);}
        if self.bound!=Some(ticket){self.needs_baseline=true;}
        let Some(serial)=self.serial.checked_add(1)else{self.invalidate();return Err(Error::Overflow);};
        self.serial=serial;
        let cap=Capture{bridge:self.identity,serial,ticket,mode};self.pending=Some(cap);Ok(cap)
    }
    pub fn needs_baseline(&self,rt:&Runtime)->bool{
        self.needs_baseline||self.bound.is_none_or(|ticket|!rt.accepts(ticket))
    }
    /// Consume only this bridge's current token. An unrelated/stale token
    /// cannot consume a newer pending capture. Failure of the current capture
    /// hides the scene and requires a new observation, not stale replay.
    fn consume(&mut self,rt:&Runtime,cap:Capture)->Result<(),Error>{
        if self.pending!=Some(cap){return Err(Error::InvalidCapture);}
        self.pending=None;self.ready=None;
        if !rt.accepts(cap.ticket){self.invalidate();return Err(Error::Blocked);}
        Ok(())
    }
    fn complete(&mut self,cap:Capture,result:Result<(),Error>)->Result<(),Error>{
        match result{
            Ok(())=>{self.bound=Some(cap.ticket);self.ready=Some(cap);self.needs_baseline=false;Ok(())},
            Err(e)=>{self.invalidate();Err(e)}
        }
    }
    /// Fresh sorted committed records. A full source commit followed by a
    /// failed consumer publication is never presented. Next capture must seed
    /// from fresh authoritative data; gameplay itself is never rolled back.
    pub fn commit_full(&mut self,rt:&Runtime,cap:Capture,h:Header,rows:&[Record])->Result<(),Error>{
        self.consume(rt,cap)?;
        let result=(||->Result<(),Error>{
            self.source.seed(rt,h,rows)?;
            let baseline=self.source.baseline(rt,&mut self.extractor)?;
            self.consumer.accept_baseline(rt,&baseline)?;
            Ok(())
        })();
        self.complete(cap,result)
    }
    /// Sorted unique final visual changes, not gameplay events. Do not
    /// coalesce away created incarnations or resource invalidation events.
    pub fn commit_delta(&mut self,rt:&Runtime,cap:Capture,h:Header,changes:&[Change])->Result<(),Error>{
        self.consume(rt,cap)?;
        if self.needs_baseline(rt){self.invalidate();return Err(Error::NeedsBaseline);}
        let result=(||->Result<(),Error>{
            let delta=self.source.apply(rt,h,changes)?;
            self.consumer.accept_delta(rt,&delta)?;
            Ok(())
        })();
        self.complete(cap,result)
    }
    /// Coordinated owner publication. A failed attempt never exposes a
    /// partially updated scene. The provisional additions roll back on
    /// error; any already-mutated source/consumer/sidecar is invalidated,
    /// not restored to the old scene. Next capture requires full reseed.
    /// The adapter supplies complete observations and valid identity/asset
    /// correspondence. Real source events must precede staging.
    pub fn commit_coordinated_full(&mut self,rt:&Runtime,cap:Capture,h:Header,rows:&[Record],
        dependencies:&mut Dependencies,transaction:Transaction<'_>)->Result<(),Error>{
        if self.pending!=Some(cap){return Err(Error::InvalidCapture);}
        let result=(||{
            if !rt.accepts(cap.ticket){return Err(Error::Blocked);}
            transaction.status().map_err(Error::Staging)?;
            dependencies.seed(rows).map_err(Error::Dependency)?;
            self.commit_full(rt,cap,h,rows)?;
            transaction.commit().map_err(Error::Staging)?;
            Ok(())
        })();
        if result.is_err(){self.invalidate();dependencies.invalidate();}
        result
    }
    /// Apply only changed dependency edges and scene records. All steps
    /// are owner-confined; the read view becomes available only after this
    /// call returns successfully. A stale token cannot poison newer work.
    pub fn commit_coordinated_delta(&mut self,rt:&Runtime,cap:Capture,h:Header,changes:&[Change],
        dependencies:&mut Dependencies,transaction:Transaction<'_>)->Result<(),Error>{
        if self.pending!=Some(cap){return Err(Error::InvalidCapture);}
        let result=(||{
            if !rt.accepts(cap.ticket){return Err(Error::Blocked);}
            if self.needs_baseline(rt){return Err(Error::NeedsBaseline);}
            transaction.status().map_err(Error::Staging)?;
            dependencies.apply_delta(&self.source,changes).map_err(Error::Dependency)?;
            self.commit_delta(rt,cap,h,changes)?;
            transaction.commit().map_err(Error::Staging)?;
            Ok(())
        })();
        if result.is_err(){self.invalidate();dependencies.invalidate();}
        result
    }
    /// Resolve a bounded journal against the last committed source state and
    /// authoritative final observations. A missed/overflowed producer or
    /// uncertain lifetime must request baseline, never fabricate absence.
    pub fn commit_observed(&mut self,rt:&Runtime,cap:Capture,h:Header,journal:&mut super::discovery::DirtyJournal,after:impl FnMut(super::VisualId)->Result<Option<Record>,super::discovery::Error>)->Result<(),Error>{
        if self.pending!=Some(cap){return Err(Error::InvalidCapture);}
        if !rt.accepts(cap.ticket){self.invalidate();return Err(Error::Blocked);}
        if self.needs_baseline(rt){self.invalidate();return Err(Error::NeedsBaseline);}
        match journal.resolve(cap,|id|self.source.find(id).copied(),after){
            Ok(changes)=>self.commit_delta(rt,cap,h,changes),
            Err(e)=>{self.invalidate();Err(Error::Discovery(e))}
        }
    }
    /// Withdraw the read view without losing the last committed baseline.
    /// Diagnostic sampled observations only: no consumer use between samples.
    /// The caller must still invalidate on uncertain lifecycle or source state.
    pub fn withdraw_presentation(&mut self){self.ready=None;}
    /// Only a successfully committed observation in the current ticket.
    /// Actual adapter must begin/invalidate every frame and before world
    /// replacement; there is no implicit observation of external ECS writes.
    pub fn presentation(&self,rt:&Runtime)->Result<Presentation<'_>,Error>{
        let cap=self.ready.ok_or(Error::Blocked)?;
        if !rt.accepts(cap.ticket)||self.needs_baseline(rt){return Err(Error::Blocked);}
        Ok(Presentation{capture:cap,header:self.consumer.header(rt)?,records:self.consumer.records(rt)?})
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::{tests::{budget,active,header,record},Space,Cell};
    use super::super::super::Event;
    #[test] fn committed_boundary_and_menu_no_gameplay_tick(){
        let b=budget();let rt=active();let mut a=Bridge::new(&b,8,4,2).unwrap();
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();assert!(a.presentation(&rt).is_err());
        assert!(a.needs_baseline(&rt));a.commit_full(&rt,cap,header(1),&[record(1,0)]).unwrap();
        let p=a.presentation(&rt).unwrap();assert_eq!(p.capture,cap);assert_eq!(p.records,[record(1,0)]);
        for mode in [Mode::Menu,Mode::Dialogue,Mode::Playing]{
            let cap=a.begin(&rt,mode,true).unwrap();assert!(a.presentation(&rt).is_err());
            a.commit_delta(&rt,cap,header(1),&[]).unwrap();
            assert_eq!(a.presentation(&rt).unwrap().header.simulation_revision,1);
            assert_eq!(a.presentation(&rt).unwrap().capture.mode(),mode);
        }
    }
    #[test] fn failure_hides_scene_and_requires_fresh_capture(){
        let b=budget();let rt=active();let mut a=Bridge::new(&b,1,2,2).unwrap();
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();a.commit_full(&rt,cap,header(1),&[record(1,0)]).unwrap();
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();
        assert!(matches!(a.commit_delta(&rt,cap,header(2),&[Change::Upsert(record(2,0))]),Err(Error::Source(IndexError::Capacity))));
        assert!(a.presentation(&rt).is_err());assert!(a.needs_baseline(&rt));
        assert_eq!(a.commit_full(&rt,cap,header(2),&[record(2,0)]),Err(Error::InvalidCapture));
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();assert_eq!(a.commit_delta(&rt,cap,header(2),&[]),Err(Error::NeedsBaseline));
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();a.commit_full(&rt,cap,header(3),&[record(2,0)]).unwrap();
        assert_eq!(a.presentation(&rt).unwrap().records,[record(2,0)]);
    }
    #[test] fn abandoned_and_foreign_tokens_cannot_publish(){
        let b=budget();let rt=active();let(mut a,mut z)=(Bridge::new(&b,4,4,2).unwrap(),Bridge::new(&b,4,4,2).unwrap());
        let first=a.begin(&rt,Mode::Playing,true).unwrap();let other=z.begin(&rt,Mode::Playing,true).unwrap();
        let next=a.begin(&rt,Mode::Playing,true).unwrap();
        assert!(next.sequence()>first.sequence());assert_eq!(a.commit_full(&rt,first,header(1),&[]),Err(Error::InvalidCapture));
        assert_eq!(a.commit_full(&rt,other,header(1),&[]),Err(Error::InvalidCapture));
        a.commit_full(&rt,next,header(1),&[]).unwrap();
        let _=a.begin(&rt,Mode::Playing,true).unwrap();let fresh=a.begin(&rt,Mode::Playing,true).unwrap();
        assert_eq!(a.commit_delta(&rt,fresh,header(2),&[]),Err(Error::NeedsBaseline));
    }
    #[test] fn same_cell_restore_and_lifecycle_invalidate(){
        let b=budget();let mut rt=active();let mut a=Bridge::new(&b,4,4,2).unwrap();
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();a.commit_full(&rt,cap,header(9),&[record(1,0)]).unwrap();
        a.invalidate();let tx=rt.begin_world_transition().unwrap();
        assert!(a.presentation(&rt).is_err());assert_eq!(a.begin(&rt,Mode::Loading,false),Err(Error::Blocked));
        rt.finish_world_transition(&tx).unwrap();
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();a.commit_full(&rt,cap,header(1),&[record(2,0)]).unwrap();
        assert_eq!(a.presentation(&rt).unwrap().records,[record(2,0)]);
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();rt.transition(Event::ResignActive).unwrap();
        assert_eq!(a.commit_delta(&rt,cap,header(2),&[]),Err(Error::Blocked));
        rt.transition(Event::BecomeActive).unwrap();assert!(a.needs_baseline(&rt));
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();a.commit_full(&rt,cap,header(2),&[]).unwrap();
        assert!(a.presentation(&rt).unwrap().records.is_empty());
    }
    #[test] fn loading_and_unready_are_not_empty_scene(){
        let b=budget();let rt=active();let mut a=Bridge::new(&b,4,4,2).unwrap();
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();a.commit_full(&rt,cap,header(1),&[record(1,0)]).unwrap();
        assert_eq!(a.begin(&rt,Mode::Loading,true),Err(Error::Blocked));assert!(a.presentation(&rt).is_err());
        assert_eq!(a.begin(&rt,Mode::Playing,false),Err(Error::Blocked));
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();assert_eq!(a.commit_delta(&rt,cap,header(2),&[]),Err(Error::NeedsBaseline));
    }
    #[test] fn space_change_requires_world_transaction(){
        let b=budget();let mut rt=active();let mut a=Bridge::new(&b,4,4,2).unwrap();
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();a.commit_full(&rt,cap,header(1),&[record(1,0)]).unwrap();
        let mut h=header(2);h.space=Space::Interior{cell:7};let mut r=record(1,0);r.cell=Cell::Interior;
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();assert_eq!(a.commit_full(&rt,cap,h,&[r]),Err(Error::Source(IndexError::SpaceChanged)));
        assert!(a.presentation(&rt).is_err());
        let tx=rt.begin_world_transition().unwrap();rt.finish_world_transition(&tx).unwrap();
        let cap=a.begin(&rt,Mode::Playing,true).unwrap();a.commit_full(&rt,cap,h,&[r]).unwrap();
        assert_eq!(a.presentation(&rt).unwrap().header.space,h.space);
    }
    #[test] fn reuse_storage_and_exact_parity(){
        let b=budget();let rt=active();let mut a=Bridge::new(&b,16,4,2).unwrap();let charge=b.snapshot().current;
        for n in 1..=64u64{
            a.invalidate();
            let cap=a.begin(&rt,Mode::Playing,true).unwrap();a.commit_full(&rt,cap,header(n*2),&[record(1,0),record(3,0)]).unwrap();
            let cap=a.begin(&rt,Mode::Playing,true).unwrap();
            a.commit_delta(&rt,cap,header(n*2+1),&[Change::Remove(record(1,0).id),Change::Upsert(record(2,0))]).unwrap();
            assert_eq!(a.presentation(&rt).unwrap().records,[record(2,0),record(3,0)]);
            assert_eq!(b.snapshot().current,charge);
        }
        drop(a);assert_eq!(b.snapshot().current,0);
    }
    #[test]
    fn coordinated_full_delta_and_capacity_neutral_swap(){
        use super::super::{discovery::{IdentityRegistry,Owner},asset_changes::AssetChanges,legacy::AssetIdentity,staging::Staging,IdentityKind};
        let b=budget();let rt=active();let mut bridge=Bridge::new(&b,2,4,2).unwrap();
        let mut deps=Dependencies::new(&b,2).unwrap();let mut ids=IdentityRegistry::new(&b,4).unwrap();
        let mut assets=AssetChanges::new(&b,4,4).unwrap();let mut staging=Staging::new(&b,4,4).unwrap();
        let charge=b.snapshot().current;
        let mut tx=staging.begin(&mut ids,&mut assets).unwrap();
        let mut old=record(2,0);old.id=tx.attach(2,Owner{kind:IdentityKind::Placed,reference:2,incarnation:0}).unwrap();
        let key=tx.observe(AssetIdentity{namespace:1,bits:2}).unwrap();old.mesh=Some(key);old.material=Some(key);
        let mut keep=record(3,0);keep.id=tx.attach(3,Owner{kind:IdentityKind::Placed,reference:3,incarnation:0}).unwrap();
        keep.mesh=Some(key);keep.material=Some(key);
        let cap=bridge.begin(&rt,Mode::Playing,true).unwrap();
        bridge.commit_coordinated_full(&rt,cap,header(1),&[old,keep],&mut deps,tx).unwrap();
        assert_eq!(deps.len(),4);
        // Insertion sorts before removal; aggregate capacity is unchanged.
        let mut tx=staging.begin(&mut ids,&mut assets).unwrap();
        let mut new=record(1,0);new.id=tx.attach(1,Owner{kind:IdentityKind::Placed,reference:1,incarnation:0}).unwrap();
        let key2=tx.observe(AssetIdentity{namespace:1,bits:1}).unwrap();new.mesh=Some(key2);new.material=Some(key2);
        let cap=bridge.begin(&rt,Mode::Playing,true).unwrap();
        bridge.commit_coordinated_delta(&rt,cap,header(2),&[Change::Upsert(new),Change::Remove(old.id)],&mut deps,tx).unwrap();
        assert_eq!(bridge.presentation(&rt).unwrap().records,&[new,keep]);
        assert_eq!(deps.route(&[key2.key],|id,_|id==new.id).unwrap(),2);
        assert_eq!(deps.route(&[key.key],|id,_|id==keep.id).unwrap(),2);
        assert_eq!(ids.get(1),Some(new.id));assert_eq!(assets.key(AssetIdentity{namespace:1,bits:1}),Some(key2));
        assert_eq!(b.snapshot().current,charge);
    }
    #[test]
    fn coordinated_late_publication_failure_hides_scene_and_rolls_back_additions(){
        use super::super::{discovery::{IdentityRegistry,Owner},asset_changes::AssetChanges,legacy::AssetIdentity,staging::Staging,IdentityKind};
        let b=budget();let rt=active();let mut bridge=Bridge::new(&b,4,4,2).unwrap();
        let mut deps=Dependencies::new(&b,4).unwrap();let mut ids=IdentityRegistry::new(&b,4).unwrap();
        let mut assets=AssetChanges::new(&b,4,4).unwrap();let mut stage=Staging::new(&b,4,4).unwrap();
        let old=record(1,0);let cap=bridge.begin(&rt,Mode::Playing,true).unwrap();
        bridge.commit_coordinated_full(&rt,cap,header(1),&[old],&mut deps,stage.begin(&mut ids,&mut assets).unwrap()).unwrap();
        let mut tx=stage.begin(&mut ids,&mut assets).unwrap();let mut new=record(2,0);
        new.id=tx.attach(2,Owner{kind:IdentityKind::Placed,reference:2,incarnation:0}).unwrap();
        let asset=AssetIdentity{namespace:1,bits:2};new.mesh=Some(tx.observe(asset).unwrap());
        let cap=bridge.begin(&rt,Mode::Playing,true).unwrap();let mut bad=header(2);bad.camera.aspect=0.0;
        assert!(matches!(bridge.commit_coordinated_delta(&rt,cap,bad,&[Change::Upsert(new)],&mut deps,tx),Err(Error::Source(_))));
        assert!(bridge.presentation(&rt).is_err());assert!(bridge.needs_baseline(&rt));assert!(deps.needs_baseline());
        assert_eq!(ids.get(2),None);assert_eq!(assets.key(asset),None);
        let cap=bridge.begin(&rt,Mode::Playing,true).unwrap();
        bridge.commit_coordinated_full(&rt,cap,header(3),&[old],&mut deps,stage.begin(&mut ids,&mut assets).unwrap()).unwrap();
        assert_eq!(bridge.presentation(&rt).unwrap().records,&[old]);assert!(!deps.needs_baseline());
    }
    #[test]
    fn coordinated_dependency_failure_and_poisoned_staging_require_baseline(){
        use super::super::{discovery::IdentityRegistry,asset_changes::AssetChanges,staging::Staging};
        let b=budget();let rt=active();let mut bridge=Bridge::new(&b,4,4,2).unwrap();
        let mut deps=Dependencies::new(&b,1).unwrap();let mut ids=IdentityRegistry::new(&b,4).unwrap();
        let mut assets=AssetChanges::new(&b,4,4).unwrap();let mut stage=Staging::new(&b,4,4).unwrap();
        let mut old=record(1,0);old.material=old.mesh;
        let cap=bridge.begin(&rt,Mode::Playing,true).unwrap();
        bridge.commit_coordinated_full(&rt,cap,header(1),&[old],&mut deps,stage.begin(&mut ids,&mut assets).unwrap()).unwrap();
        let cap=bridge.begin(&rt,Mode::Playing,true).unwrap();
        assert_eq!(bridge.commit_coordinated_delta(&rt,cap,header(2),&[Change::Upsert(record(2,0))],&mut deps,stage.begin(&mut ids,&mut assets).unwrap()),Err(Error::Dependency(DependencyError::Capacity)));
        assert!(bridge.presentation(&rt).is_err());assert!(deps.needs_baseline());
        let cap=bridge.begin(&rt,Mode::Playing,true).unwrap();let mut tx=stage.begin(&mut ids,&mut assets).unwrap();tx.abort();
        assert_eq!(bridge.commit_coordinated_full(&rt,cap,header(2),&[old],&mut deps,tx),Err(Error::Staging(StagingError::Aborted)));
        assert!(bridge.needs_baseline(&rt));
    }
    #[test]
    fn coordinated_stale_capture_does_not_consume_newer_capture(){
        use super::super::{discovery::{IdentityRegistry,Owner},asset_changes::AssetChanges,staging::Staging,IdentityKind};
        let b=budget();let rt=active();let mut bridge=Bridge::new(&b,4,4,2).unwrap();
        let mut deps=Dependencies::new(&b,4).unwrap();let mut ids=IdentityRegistry::new(&b,4).unwrap();
        let mut assets=AssetChanges::new(&b,4,4).unwrap();let mut stage=Staging::new(&b,4,4).unwrap();
        let stale=bridge.begin(&rt,Mode::Playing,true).unwrap();let cap=bridge.begin(&rt,Mode::Playing,true).unwrap();
        let mut tx=stage.begin(&mut ids,&mut assets).unwrap();
        tx.attach(9,Owner{kind:IdentityKind::Placed,reference:9,incarnation:0}).unwrap();
        assert_eq!(bridge.commit_coordinated_full(&rt,stale,header(1),&[],&mut deps,tx),Err(Error::InvalidCapture));
        assert!(ids.is_empty());assert!(!deps.needs_baseline());
        bridge.commit_coordinated_full(&rt,cap,header(1),&[],&mut deps,stage.begin(&mut ids,&mut assets).unwrap()).unwrap();
        assert!(bridge.presentation(&rt).unwrap().records.is_empty());
    }

}
