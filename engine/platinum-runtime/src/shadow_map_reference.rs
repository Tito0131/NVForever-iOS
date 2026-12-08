//! Phase 4 preparation: shadow-map metadata admission and retirement.
//! No Metal resources, GPU completion simulation, live callers or gameplay.
//! Backend must hold real resource leases through command completion, call
//! terminal notifications only after completion (or known pre-submit failure),
//! and supply authoritative identities, revisions and receiver coverage.
use super::{Runtime,WorkTicket};
use std::{marker::PhantomData,rc::Rc};
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Invalid,Stale,Busy,Exhausted}
/// Map and receiver matrix must belong to the same light/view/subresource.
/// Revisions are assigned by the future authoritative source adapter.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Identity{
    pub light:u64,pub view:u64,pub layer:u8,pub target_generation:u64,
    pub layout_revision:u64,pub light_revision:u64,pub caster_revision:u64,
}
impl Identity{
    fn valid(self)->bool{self.light!=0&&self.view!=0&&self.layer<32&&self.target_generation!=0&&self.layout_revision!=0&&self.light_revision!=0&&self.caster_revision!=0}
}
/// Conservative receiver bounds, expressed in one common world basis.
/// Caller must prove that the actual shadow projection covers this region.
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Coverage{pub min:[f64;3],pub max:[f64;3]}
impl Coverage{
    fn valid(self)->bool{(0..3).all(|i|self.min[i].is_finite()&&self.max[i].is_finite()&&self.min[i]<=self.max[i])}
    pub fn contains(self,other:Self)->bool{self.valid()&&other.valid()&&(0..3).all(|i|self.min[i]<=other.min[i]&&self.max[i]>=other.max[i])}
}
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Map{
    pub identity:Identity,pub ticket:WorkTicket,pub frame:u64,
    /// Exact matrix used to create this map; not today's recalculated matrix.
    /// Row-major, same world basis; backend selects depth convention.
    pub clip_from_world:[[f32;4];4],pub coverage:Coverage,
}
impl Map{
    fn valid(self)->bool{self.identity.valid()&&self.coverage.valid()&&self.clip_from_world.iter().flatten().all(|v|v.is_finite())&&self.clip_from_world.iter().all(|r|r.iter().any(|v|*v!=0.))}
    fn usable(self,r:&Runtime,id:Identity,required:Coverage,frame:u64,max_age:u64)->bool{
        r.accepts(self.ticket)&&self.identity==id&&self.coverage.contains(required)&&frame.checked_sub(self.frame).is_some_and(|age|age<=max_age)
    }
}
/// Legacy cadence, not an authorization to read an invalid map.
/// The phase arithmetic cannot overflow, even at u64::MAX.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Cadence{pub period:u32,pub phase:u32}
impl Cadence{
    pub fn due(self,frame:u64)->Result<bool,Error>{
        if self.period==0||self.phase>=self.period{return Err(Error::Invalid);}
        let p=u64::from(self.period);
        Ok((frame%p+u64::from(self.phase))%p==0)
    }
}
pub const PERFORMANCE:[Cadence;3]=[Cadence{period:2,phase:0},Cadence{period:2,phase:0},Cadence{period:4,phase:1}];
pub const QUALITY:[Cadence;4]=[Cadence{period:1,phase:0},Cadence{period:2,phase:1},Cadence{period:4,phase:2},Cadence{period:4,phase:0}];
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Decision{Reuse,Refresh,Unavailable,Disabled}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct WriteToken{slot:u64,serial:u64}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct ReadToken{slot:u64,serial:u64}
struct Pending{token:WriteToken,map:Map,revoked:bool}
/// One physical shadow layer, one writer or one reader command at a time.
/// The owner supplies a globally unique nonzero slot ID and never reuses it
/// while any token survives. No allocation, wait, or backend call here.
pub struct Slot{
    id:u64,next:u64,ready:Option<Map>,pending:Option<Pending>,reader:Option<ReadToken>,
    _owner:PhantomData<Rc<()>>,
}
impl Slot{
    pub fn new(id:u64)->Result<Self,Error>{
        if id==0{return Err(Error::Invalid);}
        Ok(Self{id,next:1,ready:None,pending:None,reader:None,_owner:PhantomData})
    }
    fn serial(&mut self)->Result<u64,Error>{let n=self.next;self.next=n.checked_add(1).ok_or(Error::Exhausted)?;Ok(n)}
    pub fn busy(&self)->bool{self.pending.is_some()||self.reader.is_some()}
    /// Invalidated resources cannot be sampled. Still hold outstanding command
    /// tokens until terminal status; do not reclaim or overwrite the layer.
    pub fn invalidate(&mut self){self.ready=None;if let Some(p)=&mut self.pending{p.revoked=true;}}
    /// Budget denies refresh, not validity. A valid prior map can be held when
    /// scheduled work is deferred, only inside the caller's explicit age cap.
    /// Caller must invalidate on disable, resource teardown and source events.
    pub fn decide(&self,r:&Runtime,id:Identity,required:Coverage,frame:u64,max_age:u64,cadence:Cadence,enabled:bool,refresh_budget:bool)->Result<Decision,Error>{
        let due=cadence.due(frame)?;
        if !enabled{return Ok(Decision::Disabled);}
        if !id.valid()||!required.valid(){return Err(Error::Invalid);}
        if r.admit_work().is_none()||self.busy(){return Ok(Decision::Unavailable);}
        let usable=self.ready.is_some_and(|m|m.usable(r,id,required,frame,max_age));
        if refresh_budget&&(due||!usable){Ok(Decision::Refresh)}
        else if usable{Ok(Decision::Reuse)}else{Ok(Decision::Unavailable)}
    }
    /// Before an in-place render, retire the old metadata immediately.
    /// If submit fails, finish with ok=false; never revive the overwritten map.
    pub fn begin(&mut self,r:&Runtime,map:Map)->Result<WriteToken,Error>{
        if !map.valid(){return Err(Error::Invalid);}
        if !r.accepts(map.ticket){return Err(Error::Stale);}
        if self.busy(){return Err(Error::Busy);}
        let token=WriteToken{slot:self.id,serial:self.serial()?};
        self.ready=None;self.pending=Some(Pending{token,map,revoked:false});Ok(token)
    }
    /// Only actual terminal backend status may call this method.
    pub fn finish(&mut self,r:&Runtime,token:WriteToken,current:Option<Identity>,ok:bool)->Result<bool,Error>{
        if !self.pending.as_ref().is_some_and(|p|p.token==token){return Err(Error::Stale);}
        let p=self.pending.take().ok_or(Error::Stale)?;
        let accepted=ok&&!p.revoked&&r.accepts(p.map.ticket)&&current==Some(p.map.identity);
        if accepted{self.ready=Some(p.map);}
        Ok(accepted)
    }
    /// Acquire the map AND its original receiver matrix together. This one
    /// token protects a whole submitted reader command, not individual draws.
    pub fn acquire(&mut self,r:&Runtime,id:Identity,required:Coverage,frame:u64,max_age:u64)->Result<(ReadToken,Map),Error>{
        if self.busy(){return Err(Error::Busy);}
        let map=self.ready.filter(|m|m.usable(r,id,required,frame,max_age)).ok_or(Error::Stale)?;
        let token=ReadToken{slot:self.id,serial:self.serial()?};self.reader=Some(token);Ok((token,map))
    }
    pub fn release(&mut self,token:ReadToken)->Result<(),Error>{
        if self.reader!=Some(token){return Err(Error::Stale);}
        self.reader=None;Ok(())
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::Event;
    fn active()->Runtime{let mut r=Runtime::new().unwrap();r.transition(Event::Ready).unwrap();r.transition(Event::BecomeActive).unwrap();r}
    fn identity()->Identity{Identity{light:1,view:2,layer:0,target_generation:3,layout_revision:4,light_revision:5,caster_revision:6}}
    fn coverage()->Coverage{Coverage{min:[-10.;3],max:[10.;3]}}
    fn map(r:&Runtime)->Map{Map{identity:identity(),ticket:r.admit_work().unwrap(),frame:10,clip_from_world:[[1.,0.,0.,0.],[0.,1.,0.,0.],[0.,0.,1.,0.],[0.,0.,0.,1.]],coverage:coverage()}}
    fn install(slot:&mut Slot,r:&Runtime){let w=slot.begin(r,map(r)).unwrap();assert!(slot.finish(r,w,Some(identity()),true).unwrap());}
    #[test]fn cadence_preserves_existing_schedule(){
        let p:Vec<_>=(0..4).map(|f|PERFORMANCE.iter().filter(|c|c.due(f).unwrap()).count()).collect();
        assert_eq!(p,vec![2,0,2,1]);
        assert!((0..4).all(|f|QUALITY.iter().filter(|c|c.due(f).unwrap()).count()==2));
        assert!(Cadence{period:0,phase:0}.due(0).is_err());
        assert!(PERFORMANCE[2].due(u64::MAX).unwrap());
    }
    #[test]fn map_and_matrix_are_atomic_and_readers_protect_overwrite(){
        let r=active();let mut slot=Slot::new(1).unwrap();let w=slot.begin(&r,map(&r)).unwrap();
        assert_eq!(slot.acquire(&r,identity(),coverage(),10,4),Err(Error::Busy));
        assert!(slot.finish(&r,w,Some(identity()),true).unwrap());
        let (read,held)=slot.acquire(&r,identity(),coverage(),11,4).unwrap();assert_eq!(held,map(&r));
        let mut next=map(&r);next.frame=11;next.clip_from_world[0][3]=3.;
        assert_eq!(slot.begin(&r,next),Err(Error::Busy));slot.invalidate();assert!(slot.busy());
        assert_eq!(slot.begin(&r,next),Err(Error::Busy));slot.release(read).unwrap();
        assert!(slot.acquire(&r,identity(),coverage(),11,4).is_err());
        let w2=slot.begin(&r,next).unwrap();assert_eq!(slot.finish(&r,w,Some(identity()),true),Err(Error::Stale));
        assert!(slot.finish(&r,w2,Some(identity()),true).unwrap());
        let (new,held)=slot.acquire(&r,identity(),coverage(),11,4).unwrap();assert_eq!(held,next);
        assert_eq!(slot.release(read),Err(Error::Stale));slot.release(new).unwrap();
    }
    #[test]fn stale_source_and_failure_never_publish(){
        let mut r=active();let mut slot=Slot::new(1).unwrap();
        let w=slot.begin(&r,map(&r)).unwrap();slot.invalidate();assert!(slot.busy());
        assert!(!slot.finish(&r,w,Some(identity()),true).unwrap());
        let w=slot.begin(&r,map(&r)).unwrap();let changed=Identity{caster_revision:7,..identity()};
        assert!(!slot.finish(&r,w,Some(changed),true).unwrap());
        let w=slot.begin(&r,map(&r)).unwrap();assert!(!slot.finish(&r,w,Some(identity()),false).unwrap());
        let w=slot.begin(&r,map(&r)).unwrap();r.transition(Event::ResignActive).unwrap();r.transition(Event::BecomeActive).unwrap();
        assert!(!slot.finish(&r,w,Some(identity()),true).unwrap());
        assert!(slot.acquire(&r,identity(),coverage(),10,4).is_err());
    }
    #[test]fn no_reuse_outside_coverage_age_or_identity(){
        let r=active();let mut slot=Slot::new(1).unwrap();install(&mut slot,&r);
        let cadence=PERFORMANCE[0];
        assert_eq!(slot.decide(&r,identity(),coverage(),11,2,cadence,true,false),Ok(Decision::Reuse));
        assert_eq!(slot.decide(&r,identity(),coverage(),12,2,cadence,true,true),Ok(Decision::Refresh));
        assert_eq!(slot.decide(&r,identity(),coverage(),13,2,cadence,true,false),Ok(Decision::Unavailable));
        for id in [Identity{view:9,..identity()},Identity{target_generation:9,..identity()},Identity{layout_revision:9,..identity()},Identity{light_revision:9,..identity()},Identity{caster_revision:9,..identity()}]{
            assert_eq!(slot.decide(&r,id,coverage(),11,2,cadence,true,false),Ok(Decision::Unavailable));
        }
        let outside=Coverage{max:[11.;3],..coverage()};
        assert_eq!(slot.decide(&r,identity(),outside,11,2,cadence,true,true),Ok(Decision::Refresh));
        assert_eq!(slot.decide(&r,identity(),coverage(),11,2,cadence,false,true),Ok(Decision::Disabled));
        assert!(slot.acquire(&r,identity(),coverage(),9,2).is_err());
    }
    #[test]fn wrong_slot_and_invalid_data_rejected(){
        let r=active();let mut a=Slot::new(1).unwrap();let mut b=Slot::new(2).unwrap();
        let wa=a.begin(&r,map(&r)).unwrap();let wb=b.begin(&r,map(&r)).unwrap();
        assert_eq!(a.finish(&r,wb,Some(identity()),true),Err(Error::Stale));
        assert!(a.finish(&r,wa,Some(identity()),true).unwrap());
        let mut bad=map(&r);bad.clip_from_world[0][0]=f32::NAN;assert_eq!(a.begin(&r,bad),Err(Error::Invalid));
        assert!(b.finish(&r,wb,Some(identity()),true).unwrap());
    }
}
