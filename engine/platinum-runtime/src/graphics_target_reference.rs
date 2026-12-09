//! Phase 4 preparation: bounded attachment ownership, using the existing
//! memory ledger. Backend owns physical allocations and supplies measured
//! allocation bytes; this module does not call Metal or submit commands.
use super::{Runtime,WorkTicket,memory::{Budget,Class,Reservation},graphics_frame_reference::{Request,Plan,Depth,ColorMode,Size}};
use std::{marker::PhantomData,rc::Rc};
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Error{Invalid,Busy,Stale,Exhausted,Allocation,Budget(super::memory::Error)}
/// Exact physical attachment configuration, independent of draw-list changes.
/// A different view/frame may reuse only after the previous command retires.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Key{
    size:Size,color:ColorMode,depth:Depth,opaque_copy:bool,mirror:Option<Size>,post_output:bool,
}
impl Key{
    pub fn for_request(r:Request)->Result<(Self,u64),Error>{
        let p=Plan::new(r).map_err(|_|Error::Invalid)?;
        Ok((Self{size:r.size,color:r.color,depth:p.depth,opaque_copy:r.water,mirror:r.mirror,post_output:p.payload.post_output!=0},p.payload.total().map_err(|_|Error::Invalid)?))
    }
    pub fn size(self)->Size{self.size}
    pub fn color(self)->ColorMode{self.color}
    pub fn depth(self)->Depth{self.depth}
    pub fn opaque_copy(self)->bool{self.opaque_copy}
    pub fn mirror(self)->Option<Size>{self.mirror}
    pub fn post_output(self)->bool{self.post_output}
}
/// Explicit shader ABI for a single view. Four scalar rows instead of
/// implicit matrix layout. Rows transform positions relative to camera_origin;
/// subtract the origin once, never bake camera translation into rows again.
/// All coordinates belong to the same source basis.
#[repr(C)]
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct ViewUniform{
    pub clip_rows:[[f32;4];4],
    pub camera_origin:[f32;4],
    pub viewport:[f32;4],
}
const _:()=assert!(std::mem::size_of::<ViewUniform>()==96);
const _:()=assert!(std::mem::offset_of!(ViewUniform,camera_origin)==64);
const _:()=assert!(std::mem::offset_of!(ViewUniform,viewport)==80);
impl ViewUniform{
    pub fn valid(&self)->bool{
        self.clip_rows.iter().flatten().chain(self.camera_origin.iter()).chain(self.viewport.iter()).all(|v|v.is_finite())
        && self.clip_rows.iter().all(|r|r.iter().any(|&v|v!=0.))
        && self.viewport[2]>0.&&self.viewport[3]>0.
    }
}
/// Camera-relative affine plus inverse-transpose normal rows; all row-major.
#[repr(C)]
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct RigidUniform{
    pub world_rows:[[f32;4];3],
    pub normal_rows:[[f32;4];3],
    pub orientation:[f32;4],
}
const _:()=assert!(std::mem::size_of::<RigidUniform>()==112);
const _:()=assert!(std::mem::offset_of!(RigidUniform,normal_rows)==48);
const _:()=assert!(std::mem::offset_of!(RigidUniform,orientation)==96);
impl RigidUniform{
    pub fn valid(&self)->bool{
        self.world_rows.iter().flatten().chain(self.normal_rows.iter().flatten()).chain(self.orientation.iter()).all(|v|v.is_finite())&&
        self.normal_rows.iter().all(|r|r[3]==0.&&r[..3].iter().any(|&x|x!=0.))&&
        (self.orientation[0]==1.||self.orientation[0]==-1.)&&self.orientation[1..]==[0.;3]
    }
}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct Token{owner:u64,serial:u64}
struct Held<R>{resource:R,key:Key,actual:usize,_charge:Reservation}
struct Flight<R>{held:Held<R>,token:Token,ticket:WorkTicket,revoked:bool}
/// One reusable target bundle, one flight. Owner ID must never be reused
/// while a token can survive. No blocking wait, no overlapping allocation.
pub struct TargetSlot<R>{
    id:u64,next:u64,ready:Option<Held<R>>,flight:Option<Flight<R>>,budget:Budget,
    _owner:PhantomData<Rc<()>>,
}
impl<R> TargetSlot<R>{
    pub fn new(id:u64,budget:&Budget)->Result<Self,Error>{
        if id==0{return Err(Error::Invalid);}
        Ok(Self{id,next:1,ready:None,flight:None,budget:budget.clone(),_owner:PhantomData})
    }
    pub fn busy(&self)->bool{self.flight.is_some()}
    /// Caller supplies a conservative physical ceiling BEFORE allocating.
    /// The plan's payload is only a minimum, not a valid physical ceiling.
    /// Incompatible idle targets are released before allocating replacement.
    /// Factory must release partial allocations on error.
    pub fn begin(&mut self,runtime:&Runtime,ticket:WorkTicket,request:Request,ceiling:usize,allocate:impl FnOnce(Key)->Result<(R,usize),Error>)->Result<Token,Error>{
        if !runtime.accepts(ticket){return Err(Error::Stale);}
        if self.busy(){return Err(Error::Busy);}
        let (key,min)=Key::for_request(request)?;
        if ceiling==0||u64::try_from(ceiling).map_err(|_|Error::Invalid)?<min{return Err(Error::Invalid);}
        // Frame attachments are optional diagnostic resources. Reusing them
        // must obey the same critical-pressure gate as new reservations.
        if self.budget.snapshot().pressure!=super::memory::Pressure::Normal{return Err(Error::Budget(super::memory::Error::Pressure));}
        let serial=self.next;let next=serial.checked_add(1).ok_or(Error::Exhausted)?;
        if self.ready.as_ref().is_some_and(|h|h.key!=key||h._charge.bytes()!=ceiling){drop(self.ready.take());}
        let held=if let Some(h)=self.ready.take(){h}else{
            let charge=self.budget.reserve(Class::Cache,ceiling).map_err(Error::Budget)?;
            let (resource,actual)=allocate(key)?;
            if actual==0||actual>ceiling||(actual as u64)<min{drop(resource);return Err(Error::Allocation);}
            Held{resource,key,actual,_charge:charge}
        };
        let token=Token{owner:self.id,serial};self.next=next;
        self.flight=Some(Flight{held,token,ticket,revoked:false});Ok(token)
    }
    /// Encoding only: revoked or stale frames cannot be submitted afresh.
    pub fn encoding(&self,runtime:&Runtime,token:Token)->Option<&R>{
        let f=self.flight.as_ref()?;
        (f.token==token&&!f.revoked&&runtime.accepts(f.ticket)).then_some(&f.held.resource)
    }
    /// Terminal polling must remain possible even after invalidation.
    pub fn completion_resource(&self,token:Token)->Option<&R>{
        let f=self.flight.as_ref()?;(f.token==token).then_some(&f.held.resource)
    }
    /// Call on actual terminal status, including presentation work that
    /// samples these targets. Known pre-submit failure may also retire.
    pub fn finish(&mut self,runtime:&Runtime,token:Token,ok:bool)->Result<bool,Error>{
        if !self.flight.as_ref().is_some_and(|f|f.token==token){return Err(Error::Stale);}
        let f=self.flight.take().ok_or(Error::Stale)?;
        let accepted=ok&&!f.revoked&&runtime.accepts(f.ticket);
        if accepted{self.ready=Some(f.held);}
        Ok(accepted)
    }
    pub fn trim(&mut self){drop(self.ready.take());if let Some(f)=&mut self.flight{f.revoked=true;}}
    pub fn actual_bytes(&self)->usize{self.ready.as_ref().map(|h|h.actual).or_else(||self.flight.as_ref().map(|f|f.held.actual)).unwrap_or(0)}
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::{Event,memory::{Limits,CLASS_COUNT,Pressure},graphics_frame_reference::Shadows};
    fn active()->Runtime{let mut r=Runtime::new().unwrap();r.transition(Event::Ready).unwrap();r.transition(Event::BecomeActive).unwrap();r}
    fn req()->Request{Request{size:Size{width:128,height:128},color:ColorMode::LdrLinear,shadows:Shadows::Off,water:false,mirror:None,transparent:false,post:false}}
    fn budget()->Budget{Budget::new(Limits{total:1048576,classes:[1048576;CLASS_COUNT]}).unwrap()}
    const CAP:usize=262144;
    #[test]fn exact_reuse_and_busy_retirement(){
        let r=active();let b=budget();let mut s=TargetSlot::new(1,&b).unwrap();let ticket=r.admit_work().unwrap();
        let t=s.begin(&r,ticket,req(),CAP,|_|Ok((17,131072))).unwrap();
        assert_eq!(s.encoding(&r,t),Some(&17));assert_eq!(b.snapshot().current,CAP);
        assert_eq!(s.begin(&r,ticket,req(),CAP,|_|panic!("busy allocation")),Err(Error::Busy));
        assert!(s.finish(&r,t,true).unwrap());
        let t2=s.begin(&r,ticket,req(),CAP,|_|panic!("reuse")).unwrap();
        assert_ne!(t,t2);assert_eq!(s.encoding(&r,t2),Some(&17));
        s.trim();assert_eq!(s.encoding(&r,t2),None);assert_eq!(s.completion_resource(t2),Some(&17));
        assert_eq!(b.snapshot().current,CAP);assert!(!s.finish(&r,t2,true).unwrap());assert_eq!(b.snapshot().current,0);
    }
    #[test]fn allocation_budget_and_resize(){
        let r=active();let b=budget();let mut s=TargetSlot::new(1,&b).unwrap();let ticket=r.admit_work().unwrap();
        assert_eq!(s.begin(&r,ticket,req(),1,|_|panic!("too small")),Err(Error::Invalid));
        assert_eq!(s.begin(&r,ticket,req(),CAP,|_|Ok((17,CAP+1))),Err(Error::Allocation));assert_eq!(b.snapshot().current,0);
        let t=s.begin(&r,ticket,req(),CAP,|_|Ok((17,131072))).unwrap();assert!(s.finish(&r,t,true).unwrap());
        b.set_pressure(Pressure::Critical);assert_eq!(s.begin(&r,ticket,req(),CAP,|_|panic!("pressure")),Err(Error::Budget(super::super::memory::Error::Pressure)));
        b.set_pressure(Pressure::Normal);let water=Request{water:true,..req()};
        let t=s.begin(&r,ticket,water,CAP,|k|{assert!(k.opaque_copy());assert_eq!(k.depth(),Depth::Stored);assert_eq!(b.snapshot().current,CAP);Ok((18,196608))}).unwrap();
        assert_eq!(s.encoding(&r,t),Some(&18));assert!(s.finish(&r,t,true).unwrap());
    }
    #[test]fn lifecycle_and_wrong_owner(){
        let mut r=active();let b=budget();let mut a=TargetSlot::new(1,&b).unwrap();let mut s=TargetSlot::new(2,&b).unwrap();let ticket=r.admit_work().unwrap();
        let t=a.begin(&r,ticket,req(),CAP,|_|Ok((1,131072))).unwrap();let u=s.begin(&r,ticket,req(),CAP,|_|Ok((2,131072))).unwrap();
        assert_eq!(a.finish(&r,u,true),Err(Error::Stale));
        r.transition(Event::ResignActive).unwrap();r.transition(Event::BecomeActive).unwrap();
        assert_eq!(a.encoding(&r,t),None);assert_eq!(a.completion_resource(t),Some(&1));assert!(!a.finish(&r,t,true).unwrap());assert!(!s.finish(&r,u,true).unwrap());assert_eq!(b.snapshot().current,0);
    }
}
