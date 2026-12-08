//! C2c4a: exclusive, bounded transaction for speculative NEW identity/asset
//! observations. Actual source lifetime events are processed before staging,
//! never undone. No full registry clone, no heap growth, no async publication.
//! Caller must discard proposed rows on abort and coordinate successful
//! scene/dependency publication before exposing them to any consumer.
use super::{VisualId,AssetKey,MAX_RECORDS,discovery::{IdentityRegistry,Owner,Error as IdentityError},
    asset_changes::{AssetChanges,Error as AssetError},legacy::AssetIdentity};
use super::super::memory::{Budget,Class,Error as MemError,typed::Scratch};

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Capacity,Identity(IdentityError),Asset(AssetError),Aborted}
/// Reusable undo storage. Only newly inserted bindings are logged. Existing
/// identity/revision lookups consume no log entries, including duplicates.
pub struct Staging{handles:Scratch<u64>,assets:Scratch<AssetIdentity>}
impl Staging{
    pub fn new(b:&Budget,visual_limit:usize,asset_limit:usize)->Result<Self,MemError>{
        if !(1..=MAX_RECORDS).contains(&visual_limit)||!(1..=MAX_RECORDS).contains(&asset_limit){return Err(MemError::InvalidConfig);}
        Ok(Self{handles:Scratch::new(b,Class::Frame,visual_limit,0)?,
            assets:Scratch::new(b,Class::Frame,asset_limit,AssetIdentity{namespace:0,bits:0})?})
    }
    pub fn begin<'a>(&'a mut self,ids:&'a mut IdentityRegistry,assets:&'a mut AssetChanges)->Result<Transaction<'a>,Error>{
        if assets.needs_baseline(){return Err(Error::Asset(AssetError::NeedsBaseline));}
        Ok(Transaction{scratch:self,ids,assets,handles:0,keys:0,fault:None,committed:false})
    }
}
/// Exclusive borrows hide provisional bindings from the rest of the owner.
/// Dropping without commit removes only additions, in reverse insertion
/// order. Serial counters are deliberately NOT rolled back: an abandoned
/// proposed ID/key must never alias a later successfully committed one.
/// No detaches or asset events allowed through this interface.
#[must_use]
pub struct Transaction<'a>{
    scratch:&'a mut Staging,ids:&'a mut IdentityRegistry,assets:&'a mut AssetChanges,
    handles:usize,keys:usize,fault:Option<Error>,committed:bool,
}
impl Transaction<'_>{
    fn fail<T>(&mut self,e:Error)->Result<T,Error>{self.fault=Some(e);Err(e)}
    pub fn attach(&mut self,handle:u64,owner:Owner)->Result<VisualId,Error>{
        if self.fault.is_some(){return Err(Error::Aborted);}
        let is_new=self.ids.get(handle).is_none();
        if is_new&&self.handles==self.scratch.handles.read().len(){return self.fail(Error::Capacity);}
        let id=match self.ids.attach(handle,owner){Ok(id)=>id,Err(e)=>return self.fail(Error::Identity(e))};
        if is_new{self.scratch.handles.write()[self.handles]=handle;self.handles+=1;}
        Ok(id)
    }
    /// Source has already established CPU asset presence. Does not observe
    /// or synthesize content/lifetime events; those belong to ordered intake.
    pub fn observe(&mut self,id:AssetIdentity)->Result<AssetKey,Error>{
        if self.fault.is_some(){return Err(Error::Aborted);}
        let is_new=self.assets.key(id).is_none();
        if is_new&&self.keys==self.scratch.assets.read().len(){return self.fail(Error::Capacity);}
        let key=match self.assets.observe_tentative(id){Ok(k)=>k,Err(e)=>return self.fail(Error::Asset(e))};
        if is_new{self.scratch.assets.write()[self.keys]=id;self.keys+=1;}
        Ok(key)
    }
    pub fn additions(&self)->(usize,usize){(self.handles,self.keys)}
    /// Retain only provisional additions observed by the authoritative source.
    /// Inputs are sorted exact entity handles and asset serials. Real source
    /// mutations and existing committed keys are never rolled back here.
    /// Compact the undo log so a later abort still removes all surviving additions.
    pub fn retain_observed(&mut self,handles:&[u64],keys:&[u64])->Result<(usize,usize),Error>{
        if self.fault.is_some(){return Err(Error::Aborted);}
        let old=(self.handles,self.keys);
        let mut n=0;
        for i in 0..self.handles{
            let h=self.scratch.handles.read()[i];
            if handles.binary_search(&h).is_ok(){self.scratch.handles.write()[n]=h;n+=1;}
            else{self.ids.detach(h);}
        }
        self.handles=n;n=0;
        for i in 0..self.keys{
            let id=self.scratch.assets.read()[i];
            if self.assets.key(id).is_some_and(|key|keys.binary_search(&key.key).is_ok()){
                self.scratch.assets.write()[n]=id;n+=1;
            }else{self.assets.rollback_tentative(id);}
        }
        self.keys=n;Ok((old.0-self.handles,old.1-self.keys))
    }
    pub(super) fn status(&self)->Result<(),Error>{self.fault.map_or(Ok(()),Err)}
    /// A caller-detected invalid observation poisons this transaction even
    /// if all registry operations succeeded.
    pub fn abort(&mut self){if self.fault.is_none(){self.fault=Some(Error::Aborted);}}
    /// Successful commit retains additions without copying or re-insertion.
    /// Failed commit/drop rolls back provisional entries. This is NOT a
    /// complete scene transaction: caller still owns bridge and sidecar gates.
    pub fn commit(mut self)->Result<(),Error>{
        if let Some(e)=self.fault{return Err(e);}
        self.committed=true;Ok(())
    }
}
impl Drop for Transaction<'_>{
    fn drop(&mut self){
        if self.committed{return;}
        for &id in self.scratch.assets.read()[..self.keys].iter().rev(){self.assets.rollback_tentative(id);}
        for &handle in self.scratch.handles.read()[..self.handles].iter().rev(){self.ids.detach(handle);}
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::{IdentityKind,asset_changes::Event,tests::budget};
    fn owner(reference:u32)->Owner{Owner{kind:IdentityKind::Placed,reference,incarnation:0}}
    fn asset(n:u128)->AssetIdentity{AssetIdentity{namespace:1,bits:n}}
    #[test] fn rollback_preserves_existing_bindings_and_never_reuses_serials(){
        let b=budget();let mut ids=IdentityRegistry::new(&b,4).unwrap();let mut assets=AssetChanges::new(&b,4,8).unwrap();
        let original=ids.attach(1,owner(1)).unwrap();let original_key=assets.observe(asset(1)).unwrap();
        assets.event(asset(1),Event::Modified).unwrap();let modified=assets.key(asset(1)).unwrap();
        let mut stage=Staging::new(&b,2,2).unwrap();let charge=b.snapshot().current;
        let (abandoned,key)={let mut t=stage.begin(&mut ids,&mut assets).unwrap();
            assert_eq!(t.attach(1,owner(1)).unwrap(),original);assert_eq!(t.observe(asset(1)).unwrap(),modified);
            let x=t.attach(2,owner(2)).unwrap();let k=t.observe(asset(2)).unwrap();
            assert_eq!(t.attach(2,owner(2)).unwrap(),x);assert_eq!(t.observe(asset(2)).unwrap(),k);
            assert_eq!(t.additions(),(1,1));(x,k)};
        assert_eq!(ids.get(1),Some(original));assert_eq!(ids.get(2),None);
        assert_eq!(assets.key(asset(1)),Some(modified));assert_eq!(assets.key(asset(2)),None);
        assert_eq!(assets.route(|keys|keys==[original_key.key]).unwrap(),1);
        let mut t=stage.begin(&mut ids,&mut assets).unwrap();let x=t.attach(2,owner(2)).unwrap();let k=t.observe(asset(2)).unwrap();
        assert_ne!(x,abandoned);assert_ne!(k.key,key.key);t.commit().unwrap();
        assert_eq!(ids.get(2),Some(x));assert_eq!(assets.key(asset(2)),Some(k));assert_eq!(b.snapshot().current,charge);
        drop(stage);drop(assets);drop(ids);assert_eq!(b.snapshot().current,0);
    }
    #[test] fn overflow_poison_and_atomic_rollback(){
        let b=budget();let mut ids=IdentityRegistry::new(&b,3).unwrap();let mut assets=AssetChanges::new(&b,3,4).unwrap();
        let mut stage=Staging::new(&b,1,1).unwrap();
        let mut t=stage.begin(&mut ids,&mut assets).unwrap();t.attach(1,owner(1)).unwrap();t.observe(asset(1)).unwrap();
        assert_eq!(t.attach(2,owner(2)),Err(Error::Capacity));assert_eq!(t.observe(asset(1)),Err(Error::Aborted));
        assert_eq!(t.commit(),Err(Error::Capacity));assert!(ids.is_empty());assert!(assets.is_empty());assert!(!assets.needs_baseline());
        let mut t=stage.begin(&mut ids,&mut assets).unwrap();t.attach(1,owner(1)).unwrap();t.observe(asset(1)).unwrap();
        assert_eq!(t.observe(asset(2)),Err(Error::Capacity));assert_eq!(t.commit(),Err(Error::Capacity));
        assert!(ids.is_empty());assert!(assets.is_empty());
    }
    #[test] fn registry_capacity_and_owner_failure_do_not_poison_source(){
        let b=budget();let mut ids=IdentityRegistry::new(&b,1).unwrap();let mut assets=AssetChanges::new(&b,1,4).unwrap();
        let existing=ids.attach(1,owner(1)).unwrap();let k=assets.observe(asset(1)).unwrap();
        let mut stage=Staging::new(&b,4,4).unwrap();
        let mut t=stage.begin(&mut ids,&mut assets).unwrap();assert_eq!(t.attach(1,owner(2)),Err(Error::Identity(IdentityError::OwnerChanged)));assert!(t.commit().is_err());
        let mut t=stage.begin(&mut ids,&mut assets).unwrap();assert_eq!(t.attach(2,owner(2)),Err(Error::Identity(IdentityError::Capacity)));drop(t);
        let mut t=stage.begin(&mut ids,&mut assets).unwrap();assert!(matches!(t.observe(asset(2)),Err(Error::Asset(AssetError::Registry(_)))));drop(t);
        assert_eq!(ids.get(1),Some(existing));assert_eq!(assets.key(asset(1)),Some(k));assert!(!assets.needs_baseline());
        assets.invalidate();assert!(matches!(stage.begin(&mut ids,&mut assets),Err(Error::Asset(AssetError::NeedsBaseline))));
    }
    #[test] fn retain_authoritative_additions_and_discard_sparse_orphans(){
        let b=budget();let mut ids=IdentityRegistry::new(&b,8).unwrap();let mut assets=AssetChanges::new(&b,8,4).unwrap();
        let existing=ids.attach(1,owner(1)).unwrap();let existing_key=assets.observe(asset(1)).unwrap();
        let mut stage=Staging::new(&b,8,8).unwrap();
        let mut tx=stage.begin(&mut ids,&mut assets).unwrap();
        let orphan=tx.attach(2,owner(2)).unwrap();let orphan_key=tx.observe(asset(2)).unwrap();
        let keep=tx.attach(3,owner(3)).unwrap();let keep_key=tx.observe(asset(3)).unwrap();
        assert_eq!(tx.retain_observed(&[3],&[keep_key.key]).unwrap(),(1,1));assert_eq!(tx.additions(),(1,1));
        tx.commit().unwrap();
        assert_eq!(ids.get(1),Some(existing));assert_eq!(assets.key(asset(1)),Some(existing_key));
        assert_eq!(ids.get(2),None);assert_eq!(assets.key(asset(2)),None);
        assert_eq!(ids.get(3),Some(keep));assert_eq!(assets.key(asset(3)),Some(keep_key));
        let mut tx=stage.begin(&mut ids,&mut assets).unwrap();
        assert_ne!(tx.attach(2,owner(2)).unwrap(),orphan);let k=tx.observe(asset(2)).unwrap();assert_ne!(k.key,orphan_key.key);
        tx.attach(4,owner(4)).unwrap();tx.observe(asset(4)).unwrap();
        assert_eq!(tx.retain_observed(&[2],&[k.key]).unwrap(),(1,1));drop(tx);
        assert_eq!(ids.get(2),None);assert_eq!(ids.get(4),None);assert_eq!(assets.key(asset(2)),None);assert_eq!(assets.key(asset(4)),None);
        assert_eq!(ids.get(3),Some(keep));assert_eq!(assets.key(asset(3)),Some(keep_key));
    }
    #[test] fn actual_revocations_survive_speculative_abort_and_churn(){
        let b=budget();let mut ids=IdentityRegistry::new(&b,4).unwrap();let mut assets=AssetChanges::new(&b,4,4).unwrap();
        let old=ids.attach(1,owner(1)).unwrap();let k=assets.observe(asset(1)).unwrap();
        ids.detach(1);assets.event(asset(1),Event::Removed).unwrap();
        let mut stage=Staging::new(&b,2,2).unwrap();let charge=b.snapshot().current;
        for _ in 0..1024{let mut t=stage.begin(&mut ids,&mut assets).unwrap();
            assert_ne!(t.attach(1,owner(1)).unwrap(),old);assert_ne!(t.observe(asset(1)).unwrap().key,k.key);
            t.abort();assert_eq!(t.commit(),Err(Error::Aborted));assert!(ids.is_empty());assert!(assets.is_empty());assert_eq!(b.snapshot().current,charge);}
        assert_eq!(assets.route(|keys|keys==[k.key]).unwrap(),1);
    }
}
