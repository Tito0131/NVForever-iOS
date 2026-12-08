//! C2b1: bounded, ordered asset lifecycle intake. Source must deliver every
//! semantic content/lifetime event in order before committed observation.
//! No Bevy hooks, resource payloads, GPU readiness or reverse index here.
use super::{AssetKey,index::MAX_CHANGES,legacy::{AssetIdentity,AssetRegistry,Error as RegistryError}};
use super::super::memory::{Budget,Class,Error as MemError,typed::Scratch};
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Event{Added,Modified,Removed}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Memory(MemError),Registry(RegistryError),Capacity,NeedsBaseline,RoutingFailed}
impl From<MemError> for Error{fn from(e:MemError)->Self{Self::Memory(e)}}
impl From<RegistryError> for Error{fn from(e:RegistryError)->Self{Self::Registry(e)}}
/// One owner/asset identity domain. Monotonic keys survive reset. Revision
/// updates must not be coalesced before intake (A->B->A still changes content
/// history). Only routing keys may be deduplicated. Unknown assets do not
/// consume storage until the adapter observes them as a dependency.
pub struct AssetChanges{
    registry:AssetRegistry,dirty:Scratch<u64>,len:usize,fault:bool,
}
impl AssetChanges{
    pub fn new(b:&Budget,assets:usize,notices:usize)->Result<Self,Error>{
        if !(1..=MAX_CHANGES).contains(&notices){return Err(MemError::InvalidConfig.into());}
        Ok(Self{registry:AssetRegistry::new(b,assets)?,dirty:Scratch::new(b,Class::Frame,notices,0)?,len:0,fault:false})
    }
    pub fn len(&self)->usize{self.registry.len()}
    pub fn is_empty(&self)->bool{self.registry.is_empty()}
    pub fn needs_baseline(&self)->bool{self.fault}
    /// No consumer may reuse a committed scene while known dependencies await routing.
    pub fn has_pending_changes(&self)->bool{self.fault||self.len!=0}
    pub fn invalidate(&mut self){self.fault=true;}
    /// Caller must have invalidated the scene bridge and all old resource
    /// bindings before resetting; next publication must be a full baseline.
    /// Never restore or reuse old asset keys after event loss.
    pub fn reset_for_baseline(&mut self){self.registry.clear();self.len=0;self.fault=false;}
    pub fn key(&self,id:AssetIdentity)->Option<AssetKey>{
        if self.fault{None}else{self.registry.key(id)}
    }
    /// Source must confirm current CPU asset presence before observing.
    pub fn observe(&mut self,id:AssetIdentity)->Result<AssetKey,Error>{
        if self.fault{return Err(Error::NeedsBaseline);}
        match self.registry.observe(id){Ok(k)=>Ok(k),Err(e)=>{self.fault=true;Err(e.into())}}
    }
    // Exclusive staging borrow: a speculative new observation may fail
    // without poisoning the actual event stream. Never rollback real events.
    pub(super) fn observe_tentative(&mut self,id:AssetIdentity)->Result<AssetKey,Error>{
        if self.fault{return Err(Error::NeedsBaseline);}
        Ok(self.registry.observe(id)?)
    }
    pub(super) fn rollback_tentative(&mut self,id:AssetIdentity){
        // Staging records only previously absent IDs; exclusive borrow
        // prevents concurrent event intake. Preserve monotonic key serial.
        self.registry.remove(id);
    }
    /// Process every actual event, not the final handle alone. An unexpected
    /// Added for an already tracked handle is treated as replacement, never
    /// as proof that old content is safe. Removed+Added yields a new key.
    /// Unknown IDs are irrelevant to already tracked dependents. A source
    /// event gap must call invalidate even if the currently known IDs match.
    pub fn event(&mut self,id:AssetIdentity,event:Event)->Result<(),Error>{
        if self.fault{return Err(Error::NeedsBaseline);}
        if id.namespace==0{self.fault=true;return Err(RegistryError::InvalidAsset.into());}
        let Some(old)=self.registry.key(id)else{return Ok(());};
        if self.len==self.dirty.read().len(){self.fault=true;return Err(Error::Capacity);}
        match event{
            Event::Modified=>{if let Err(e)=self.registry.modified(id){self.fault=true;return Err(e.into());}}
            Event::Added|Event::Removed=>{self.registry.remove(id);}
        }
        self.dirty.write()[self.len]=old.key;self.len+=1;Ok(())
    }
    /// Sorted unique invalidated asset keys, not content revisions. The
    /// callback must route ALL dependent visual roles (including removed
    /// resources), or return false. A failed callback may have partially
    /// populated a journal; caller must discard it and invalidate the bridge.
    /// Only clear notices after successful routing. No allocation/heap growth.
    pub fn route(&mut self,mut route:impl FnMut(&[u64])->bool)->Result<usize,Error>{
        if self.fault{return Err(Error::NeedsBaseline);}
        let rows=&mut self.dirty.write()[..self.len];rows.sort_unstable();
        let mut n=0;
        for i in 0..rows.len(){if n==0||rows[n-1]!=rows[i]{rows[n]=rows[i];n+=1;}}
        if !route(&rows[..n]){self.fault=true;return Err(Error::RoutingFailed);}
        self.len=0;Ok(n)
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::{tests::{budget,active,header,record},integration::{Bridge,Mode},discovery::DirtyJournal};
    fn id(namespace:u32,bits:u128)->AssetIdentity{AssetIdentity{namespace,bits}}
    #[test] fn ordered_revisions_and_role_namespace(){
        let b=budget();let mut a=AssetChanges::new(&b,4,8).unwrap();let charge=b.snapshot().current;
        let x=id(1,7);let y=id(2,7);let k=a.observe(x).unwrap();let other=a.observe(y).unwrap();
        a.event(x,Event::Modified).unwrap();a.event(x,Event::Modified).unwrap();
        assert!(a.has_pending_changes());assert_eq!(a.key(x).unwrap().revision,3);assert_eq!(a.key(y),Some(other));
        assert_eq!(a.route(|keys|keys==[k.key]).unwrap(),1);assert!(!a.has_pending_changes());
        assert_eq!(a.route(|keys|keys.is_empty()).unwrap(),0);
        assert_eq!(b.snapshot().current,charge);drop(a);assert_eq!(b.snapshot().current,0);
    }
    #[test] fn removal_replacement_and_hidden_aba(){
        let b=budget();let mut a=AssetChanges::new(&b,2,8).unwrap();let x=id(1,7);
        let k=a.observe(x).unwrap();a.event(x,Event::Removed).unwrap();assert_eq!(a.key(x),None);
        a.event(x,Event::Added).unwrap();let next=a.observe(x).unwrap();assert_ne!(next.key,k.key);
        a.event(x,Event::Added).unwrap();let last=a.observe(x).unwrap();assert_ne!(last.key,next.key);
        assert_eq!(a.route(|keys|keys==[k.key,next.key]).unwrap(),2);
    }
    #[test] fn unknown_events_bounded_and_overflow_fail_closed(){
        let b=budget();let mut a=AssetChanges::new(&b,1,1).unwrap();let x=id(1,7);
        for i in 0..1000{a.event(id(2,i),Event::Modified).unwrap();}
        let k=a.observe(x).unwrap();a.event(x,Event::Modified).unwrap();
        assert_eq!(a.event(x,Event::Modified),Err(Error::Capacity));assert!(a.needs_baseline());
        assert_eq!(a.key(x),None);assert_eq!(a.observe(x),Err(Error::NeedsBaseline));
        assert_eq!(a.route(|_|panic!("fault must block callback")),Err(Error::NeedsBaseline));
        a.reset_for_baseline();assert_ne!(a.observe(x).unwrap().key,k.key);
    }
    #[test] fn routing_failure_and_explicit_gap_require_reseed(){
        let b=budget();let mut a=AssetChanges::new(&b,2,4).unwrap();let x=id(1,3);
        let k=a.observe(x).unwrap();a.event(x,Event::Modified).unwrap();
        assert_eq!(a.route(|_|false),Err(Error::RoutingFailed));assert!(a.needs_baseline());
        a.reset_for_baseline();let n=a.observe(x).unwrap();assert_ne!(n.key,k.key);
        a.invalidate();assert_eq!(a.event(x,Event::Removed),Err(Error::NeedsBaseline));
        a.reset_for_baseline();assert_ne!(a.observe(x).unwrap().key,n.key);
    }
    #[test] fn routes_shared_asset_to_all_visual_roles_and_exact_consumer(){
        let b=budget();let rt=active();let mut a=AssetChanges::new(&b,4,8).unwrap();
        let mut bridge=Bridge::new(&b,8,8,2).unwrap();let mut journal=DirtyJournal::new(&b,8).unwrap();
        let x=id(1,7);let y=id(2,7);let mesh=a.observe(x).unwrap();let mat=a.observe(y).unwrap();
        let mut old=[record(1,0),record(2,0),record(3,0)];
        old[0].mesh=Some(mesh);old[1].mesh=Some(mesh);old[2].mesh=Some(mat);
        old[0].material=Some(mat);old[2].material=Some(mat);
        let cap=bridge.begin(&rt,Mode::Playing,true).unwrap();bridge.commit_full(&rt,cap,header(1),&old).unwrap();
        a.event(x,Event::Modified).unwrap();a.event(y,Event::Modified).unwrap();
        let cap=bridge.begin(&rt,Mode::Playing,true).unwrap();journal.begin(cap);
        assert_eq!(a.route(|keys|{
            for r in old{if [r.mesh,r.material].into_iter().flatten().any(|k|keys.binary_search(&k.key).is_ok())&&journal.mark(cap,r.id).is_err(){return false;}}
            true
        }).unwrap(),2);
        let mut new=old;new[0].mesh=a.key(x);new[1].mesh=a.key(x);new[2].mesh=a.key(y);
        new[0].material=a.key(y);new[2].material=a.key(y);
        bridge.commit_observed(&rt,cap,header(2),&mut journal,|v|Ok(new.iter().find(|r|r.id==v).copied())).unwrap();
        assert_eq!(bridge.presentation(&rt).unwrap().records,new.as_slice());
    }
}
