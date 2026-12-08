//! C2b2: bounded reverse dependency routing, no scene-wide scan.
//! Fixed node pool, open-addressed visual/role locator, intrusive asset hash
//! buckets. Full key equality; expected O(1) edits, O(bucket occupancy) route.
//! Worst-case hash collisions/fanout are bounded but not constant time.
//! Owner must advance this sidecar from the same committed rows as the bridge.
use super::{Record,VisualId,AssetKey,MAX_RECORDS,index::{Change,SceneIndex,MAX_CHANGES}};
use super::super::memory::{Budget,Class,Error as MemError,typed::Scratch};
use std::{marker::PhantomData,rc::Rc};
const NIL:u32=u32::MAX;
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Role{Mesh,Material}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Memory(MemError),Invalid,Capacity,OutOfSync,NeedsBaseline,RoutingFailed}
impl From<MemError> for Error{fn from(e:MemError)->Self{Self::Memory(e)}}
#[derive(Clone,Copy)]
struct Node{key:u64,id:VisualId,role:Role,prev:u32,next:u32}
const EMPTY:Node=Node{key:0,id:Record::EMPTY.id,role:Role::Mesh,prev:NIL,next:NIL};
fn mix(x:u64)->u64{
    let x=x.wrapping_add(0x9e3779b97f4a7c15);
    let x=(x^(x>>30)).wrapping_mul(0xbf58476d1ce4e5b9);
    let x=(x^(x>>27)).wrapping_mul(0x94d049bb133111eb);x^(x>>31)
}
fn visual_hash(id:VisualId,role:Role)->u64{
    let a=u64::from(id.reference)<<32|u64::from(id.incarnation);
    let b=u64::from(id.part)<<32|(id.kind as u64)<<8|role as u64;
    mix(a^mix(b))
}
pub struct Dependencies{
    nodes:Scratch<Node>,locator:Scratch<u32>,heads:Scratch<u32>,
    free:u32,len:usize,fault:bool,_owner:PhantomData<Rc<()>>,
}
impl Dependencies{
    /// Two possible dependencies per visual. All storage is charged and
    /// initialized once. No new allocation, resizing or tombstone buildup.
    pub fn new(b:&Budget,visual_capacity:usize)->Result<Self,Error>{
        if !(1..=MAX_RECORDS).contains(&visual_capacity){return Err(MemError::InvalidConfig.into());}
        let n=visual_capacity*2;let buckets=(n*2).next_power_of_two();
        let mut x=Self{nodes:Scratch::new(b,Class::Persistent,n,EMPTY)?,
            locator:Scratch::new(b,Class::Persistent,buckets,NIL)?,
            heads:Scratch::new(b,Class::Persistent,buckets,NIL)?,
            free:NIL,len:0,fault:true,_owner:PhantomData};
        x.clear();Ok(x)
    }
    pub fn len(&self)->usize{self.len}
    pub fn is_empty(&self)->bool{self.len==0}
    pub fn needs_baseline(&self)->bool{self.fault}
    pub fn invalidate(&mut self){self.fault=true;}
    fn fail<T>(&mut self,e:Error)->Result<T,Error>{self.fault=true;Err(e)}
    fn clear(&mut self){
        self.locator.clear(NIL);self.heads.clear(NIL);
        let nodes=self.nodes.write();let n=nodes.len();
        for(i,node)in nodes.iter_mut().enumerate(){*node=Node{next:if i+1<n{(i+1)as u32}else{NIL},..EMPTY};}
        self.free=0;self.len=0;self.fault=false;
    }
    fn locate(&self,id:VisualId,role:Role)->Result<usize,usize>{
        let slots=self.locator.read();let mask=slots.len()-1;let start=visual_hash(id,role)as usize&mask;
        for step in 0..slots.len(){let p=(start+step)&mask;let idx=slots[p];
            if idx==NIL{return Err(p);}
            let node=self.nodes.read()[idx as usize];
            if node.id==id&&node.role==role{return Ok(p);}
        }
        unreachable!("locator stays at most half full")
    }
    fn key(&self,id:VisualId,role:Role)->Option<u64>{
        self.locate(id,role).ok().map(|p|self.nodes.read()[self.locator.read()[p]as usize].key)
    }
    fn bucket(&self,key:u64)->usize{mix(key)as usize&(self.heads.read().len()-1)}
    fn add(&mut self,id:VisualId,role:Role,key:u64){
        let slot=self.locate(id,role).expect_err("new binding");let idx=self.free;
        let bucket=self.bucket(key);let head=self.heads.read()[bucket];let nodes=self.nodes.write();
        self.free=nodes[idx as usize].next;
        nodes[idx as usize]=Node{key,id,role,prev:NIL,next:head};
        if head!=NIL{nodes[head as usize].prev=idx;}
        self.heads.write()[bucket]=idx;self.locator.write()[slot]=idx;self.len+=1;
    }
    fn remove(&mut self,id:VisualId,role:Role){
        let mut hole=self.locate(id,role).expect("existing binding");let idx=self.locator.read()[hole];
        let node=self.nodes.read()[idx as usize];let bucket=self.bucket(node.key);
        let nodes=self.nodes.write();
        if node.prev==NIL{self.heads.write()[bucket]=node.next;}else{nodes[node.prev as usize].next=node.next;}
        if node.next!=NIL{nodes[node.next as usize].prev=node.prev;}
        // Backshift only locator entries; stable pool indices preserve links.
        let slots=self.locator.write();let mask=slots.len()-1;slots[hole]=NIL;
        let mut p=(hole+1)&mask;
        while slots[p]!=NIL{
            let e=nodes[slots[p]as usize];let home=visual_hash(e.id,e.role)as usize&mask;
            if (hole.wrapping_sub(home)&mask)<(p.wrapping_sub(home)&mask){slots[hole]=slots[p];slots[p]=NIL;hole=p;}
            p=(p+1)&mask;
        }
        nodes[idx as usize]=Node{next:self.free,..EMPTY};self.free=idx;self.len-=1;
    }
    fn keys(r:Option<&Record>)->[Option<AssetKey>;2]{r.map_or([None,None],|r|[r.mesh,r.material])}
    /// Apply committed before/after bindings for one visual. The caller is
    /// authoritative for row existence; this verifies old bindings, not rows
    /// with no assets. Revision-only changes do not relink the same asset.
    /// Preflight both roles and capacity, remove first then insert. Faults
    /// poison the sidecar; caller invalidates bridge and reseeds both.
    pub fn replace(&mut self,before:Option<&Record>,after:Option<&Record>)->Result<(),Error>{
        if self.fault{return Err(Error::NeedsBaseline);}
        let Some(id)=before.or(after).map(|r|r.id)else{return self.fail(Error::Invalid);};
        if !id.valid()||before.is_some_and(|r|r.id!=id)||after.is_some_and(|r|r.id!=id){return self.fail(Error::Invalid);}
        let old=Self::keys(before);let new=Self::keys(after);
        if old.into_iter().chain(new).flatten().any(|k|!k.valid()){return self.fail(Error::Invalid);}
        let old=old.map(|k|k.map(|k|k.key));let new=new.map(|k|k.map(|k|k.key));
        let roles=[Role::Mesh,Role::Material];
        for i in 0..2{if self.key(id,roles[i])!=old[i]{return self.fail(Error::OutOfSync);}}
        let removed=old.iter().flatten().count();let inserted=new.iter().flatten().count();
        if self.len-removed+inserted>self.nodes.read().len(){return self.fail(Error::Capacity);}
        for i in 0..2{if old[i]!=new[i]&&old[i].is_some(){self.remove(id,roles[i]);}}
        for i in 0..2{if old[i]!=new[i]{if let Some(k)=new[i]{self.add(id,roles[i],k);}}}
        Ok(())
    }
    /// Batch sidecar edits against the actual committed scene index. Validate
    /// every old binding and the final aggregate capacity before mutation.
    /// Release obsolete edges across the entire batch before adding edges.
    /// No full scene scan; unchanged role keys are not relinked.
    pub(super) fn apply_delta(&mut self,prior:&SceneIndex,changes:&[Change])->Result<(),Error>{
        if self.fault{return Err(Error::NeedsBaseline);}
        if changes.len()>MAX_CHANGES{return self.fail(Error::Capacity);}
        if changes.windows(2).any(|w|w[0].id()>=w[1].id()){return self.fail(Error::Invalid);}
        let roles=[Role::Mesh,Role::Material];
        let mut removed=0usize;let mut added=0usize;
        for &change in changes{
            let id=change.id();
            if !id.valid(){return self.fail(Error::Invalid);}
            let before=prior.find(id);
            let after=match &change{Change::Upsert(r)=>Some(r),Change::Remove(_)=>{
                if before.is_none(){return self.fail(Error::OutOfSync);}None
            }};
            let old=Self::keys(before);let new=Self::keys(after);
            if old.into_iter().chain(new).flatten().any(|k|!k.valid()){return self.fail(Error::Invalid);}
            for j in 0..2{
                let old=old[j].map(|k|k.key);let new=new[j].map(|k|k.key);
                if self.key(id,roles[j])!=old{return self.fail(Error::OutOfSync);}
                if old!=new{removed+=usize::from(old.is_some());added+=usize::from(new.is_some());}
            }
        }
        let Some(final_len)=self.len.checked_sub(removed).and_then(|n|n.checked_add(added))else{return self.fail(Error::OutOfSync);};
        if final_len>self.nodes.read().len(){return self.fail(Error::Capacity);}
        // The index is immutably borrowed throughout. No fallible callback
        // or external mutation can change these preflighted observations.
        for &change in changes{
            let id=change.id();let old=Self::keys(prior.find(id)).map(|k|k.map(|k|k.key));
            let new=Self::keys(match &change{Change::Upsert(r)=>Some(r),Change::Remove(_)=>None}).map(|k|k.map(|k|k.key));
            for j in 0..2{if old[j]!=new[j]&&old[j].is_some(){self.remove(id,roles[j]);}}
        }
        for &change in changes{
            let id=change.id();let old=Self::keys(prior.find(id)).map(|k|k.map(|k|k.key));
            let new=Self::keys(match &change{Change::Upsert(r)=>Some(r),Change::Remove(_)=>None}).map(|k|k.map(|k|k.key));
            for j in 0..2{if old[j]!=new[j]{if let Some(k)=new[j]{self.add(id,roles[j],k);}}}
        }
        debug_assert_eq!(self.len,final_len);Ok(())
    }
    /// Explicit full reseed from ordered, unique committed records. Keep
    /// bridge hidden until both baseline and dependency index are ready.
    pub fn seed(&mut self,rows:&[Record])->Result<(),Error>{
        if rows.windows(2).any(|w|w[0].id>=w[1].id){return self.fail(Error::Invalid);}
        self.clear();for r in rows{self.replace(None,Some(r))?;}Ok(())
    }
    /// Route each matching visual-role edge exactly once for sorted distinct
    /// asset keys. Shared mesh/material may emit the same visual twice; the
    /// journal deduplicates final visual IDs. No unrelated scene traversal;
    /// collisions are checked by exact key. Callback false poisons sidecar.
    /// The caller must discard partially populated journal on any failure.
    pub fn route(&mut self,keys:&[u64],mut visit:impl FnMut(VisualId,Role)->bool)->Result<usize,Error>{
        if self.fault{return Err(Error::NeedsBaseline);}
        if keys.contains(&0)||keys.windows(2).any(|w|w[0]>=w[1]){return self.fail(Error::Invalid);}
        let mut count=0;
        for &key in keys{let mut idx=self.heads.read()[self.bucket(key)];
            while idx!=NIL{let node=self.nodes.read()[idx as usize];idx=node.next;
                if node.key==key{if !visit(node.id,node.role){return self.fail(Error::RoutingFailed);}count+=1;}
            }
        }
        Ok(count)
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::{tests::{budget,active,header,record},asset_changes::{AssetChanges,Event},legacy::AssetIdentity,discovery::DirtyJournal,integration::{Bridge,Mode}};
    fn key(n:u64)->AssetKey{AssetKey{key:n,revision:1}}
    fn row(n:u32,mesh:Option<u64>,mat:Option<u64>)->Record{
        let mut r=record(n,0);r.mesh=mesh.map(key);r.material=mat.map(key);
        if mesh.is_none(){r.presence.prepared=false;r.presence.drawable=false;}r
    }
    fn collect(d:&mut Dependencies,keys:&[u64])->Vec<(VisualId,Role)>{
        let mut out=Vec::new();let n=d.route(keys,|id,role|{out.push((id,role));true}).unwrap();assert_eq!(n,out.len());
        out.sort_unstable_by_key(|&(id,role)|(id,role as u8));out
    }
    #[test] fn shared_roles_revisions_and_replacement(){
        let b=budget();let mut d=Dependencies::new(&b,4).unwrap();let charge=b.snapshot().current;
        let a=row(1,Some(7),Some(7));let c=row(2,Some(7),Some(8));let z=row(3,None,None);
        d.seed(&[a,c,z]).unwrap();assert_eq!(d.len(),4);
        assert_eq!(collect(&mut d,&[7]),[(a.id,Role::Mesh),(a.id,Role::Material),(c.id,Role::Mesh)]);
        let mut changed=a;changed.mesh.as_mut().unwrap().revision=2;d.replace(Some(&a),Some(&changed)).unwrap();
        assert_eq!(collect(&mut d,&[7]).len(),3);
        let next=row(1,Some(8),None);d.replace(Some(&changed),Some(&next)).unwrap();
        assert_eq!(collect(&mut d,&[7]),[(c.id,Role::Mesh)]);
        assert_eq!(collect(&mut d,&[8]),[(next.id,Role::Mesh),(c.id,Role::Material)]);
        d.replace(Some(&c),None).unwrap();d.replace(Some(&next),None).unwrap();assert!(d.is_empty());
        assert_eq!(b.snapshot().current,charge);drop(d);assert_eq!(b.snapshot().current,0);
    }
    #[test] fn capacity_and_stale_old_bindings_fail_closed(){
        let b=budget();let mut d=Dependencies::new(&b,1).unwrap();let a=row(1,Some(1),Some(2));let c=row(2,Some(3),None);
        d.seed(&[a]).unwrap();assert_eq!(d.replace(None,Some(&c)),Err(Error::Capacity));assert!(d.needs_baseline());
        assert_eq!(d.route(&[1],|_,_|panic!("poisoned index")),Err(Error::NeedsBaseline));
        d.seed(&[a]).unwrap();let stale=row(1,Some(9),Some(2));assert_eq!(d.replace(Some(&stale),None),Err(Error::OutOfSync));
        d.seed(&[a]).unwrap();assert_eq!(d.route(&[1],|_,_|false),Err(Error::RoutingFailed));
        d.seed(&[a]).unwrap();assert_eq!(d.route(&[2,1],|_,_|true),Err(Error::Invalid));
        d.seed(&[]).unwrap();assert!(d.is_empty());
    }
    #[test] fn collisions_backshift_and_pool_churn(){
        let b=budget();let mut d=Dependencies::new(&b,8).unwrap();
        let keys:Vec<_>=(1..10000).filter(|&k|d.bucket(k)==31).take(8).collect();
        let rows:Vec<_>=(1..100000).filter(|&i|visual_hash(row(i,None,None).id,Role::Mesh)as usize&31==31).take(8)
            .enumerate().map(|(i,n)|row(n,Some(keys[i]),None)).collect();
        d.seed(&rows).unwrap();let mut live=[true;8];
        for i in [3,0,6,2,7,1,5,4]{d.replace(Some(&rows[i]),None).unwrap();live[i]=false;
            for j in 0..8{assert_eq!(collect(&mut d,&[keys[j]]),if live[j]{vec![(rows[j].id,Role::Mesh)]}else{vec![]});}}
        for i in 1..1025{let r=row(i,Some(7),Some(7));d.replace(None,Some(&r)).unwrap();
            assert_eq!(collect(&mut d,&[7]).len(),2);d.replace(Some(&r),None).unwrap();}
        assert!(d.is_empty());
    }
    #[test] fn asset_event_routes_exact_delta_without_full_scan(){
        let b=budget();let rt=active();let mut a=AssetChanges::new(&b,4,8).unwrap();
        let mut d=Dependencies::new(&b,8).unwrap();let mut bridge=Bridge::new(&b,8,8,2).unwrap();let mut journal=DirtyJournal::new(&b,8).unwrap();
        let x=AssetIdentity{namespace:1,bits:7};let y=AssetIdentity{namespace:2,bits:7};
        let k=a.observe(x).unwrap();let m=a.observe(y).unwrap();
        let old=[row(1,Some(k.key),Some(k.key)),row(2,Some(k.key),None),row(3,Some(m.key),None)];
        d.seed(&old).unwrap();let cap=bridge.begin(&rt,Mode::Playing,true).unwrap();bridge.commit_full(&rt,cap,header(1),&old).unwrap();
        a.event(x,Event::Modified).unwrap();let cap=bridge.begin(&rt,Mode::Playing,true).unwrap();journal.begin(cap);
        let mut routed=0;a.route(|keys|match d.route(keys,|id,_|journal.mark(cap,id).is_ok()){Ok(n)=>{routed=n;true},Err(_)=>false}).unwrap();
        assert_eq!(routed,3);let mut new=old;new[0].mesh=a.key(x);new[0].material=a.key(x);new[1].mesh=a.key(x);
        bridge.commit_observed(&rt,cap,header(2),&mut journal,|id|Ok(new.iter().find(|r|r.id==id).copied())).unwrap();
        for (before,after) in old.iter().zip(new.iter()){d.replace(Some(before),Some(after)).unwrap();}
        assert_eq!(bridge.presentation(&rt).unwrap().records,new.as_slice());
        assert_eq!(collect(&mut d,&[m.key]),[(old[2].id,Role::Mesh)]);
    }
    #[test] fn deterministic_mixed_churn_matches_independent_oracle(){
        let b=budget();let mut d=Dependencies::new(&b,64).unwrap();
        let mut rows=[None;64];d.seed(&[]).unwrap();let charge=b.snapshot().current;let mut rng=23u64;
        for _ in 0..4096{rng=rng.wrapping_mul(6364136223846793005).wrapping_add(1);let i=(rng>>32)as usize%64;
            let next=if rng&7==0{None}else{Some(row(i as u32+1,Some((rng>>16)%19+1),if rng&3==0{None}else{Some((rng>>24)%19+1)}))};
            if rows[i].is_some()||next.is_some(){d.replace(rows[i].as_ref(),next.as_ref()).unwrap();}rows[i]=next;
            let key=(rng>>40)%19+1;let mut expected=Vec::new();
            for r in rows.iter().flatten(){if r.mesh.is_some_and(|k|k.key==key){expected.push((r.id,Role::Mesh));}
                if r.material.is_some_and(|k|k.key==key){expected.push((r.id,Role::Material));}}
            assert_eq!(collect(&mut d,&[key]),expected);assert_eq!(b.snapshot().current,charge);
        }
    }
}
