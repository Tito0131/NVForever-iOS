//! Validated dependency waves over the bounded worker pool. Graph compilation
//! and buffer allocation are control-plane operations; execution never waits
//! on a worker or exposes a partially completed graph to gameplay.
use super::{Pool, Lane, BatchHandle, Error, JobError, MAX_BATCH};
use super::super::{Runtime, WorkTicket};
use std::{marker::PhantomData, rc::Rc,sync::{Arc,atomic::{AtomicU64,Ordering}}};

pub const MAX_DEPS: usize = 8;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GraphError {
    InvalidNode, InvalidDependency, Cycle, Allocation, AlreadyRunning, NotRunning,
    WrongPool, Stale, Cancelled, NotComplete, OutputSize, Build(JobError), Pool(Error),
}
#[derive(Clone, Copy)]
pub struct Node<I> {
    input: I,
    deps: [u16;MAX_DEPS],
    len: usize,
}
impl<I> Node<I> {
    pub fn new(input:I,deps:&[usize])->Result<Self,GraphError> {
        if deps.len()>MAX_DEPS { return Err(GraphError::InvalidDependency); }
        let mut stored=[0;MAX_DEPS];
        for (i,&d) in deps.iter().enumerate() {
            if d>=MAX_BATCH || deps[..i].contains(&d) { return Err(GraphError::InvalidDependency); }
            stored[i]=d as u16;
        }
        Ok(Self{input,deps:stored,len:deps.len()})
    }
    fn dependencies(&self)->&[u16] { &self.deps[..self.len] }
}
/// Fixed input order is the deterministic result order. Topological waves
/// group only nodes whose predecessors have all completed in earlier waves.
pub struct Plan<I> {
    nodes:Vec<Node<I>>,
    order:Vec<usize>,
    ends:Vec<usize>,
    max_wave:usize,
}
impl<I:Copy> Plan<I> {
    pub fn new(nodes:&[Node<I>])->Result<Self,GraphError> {
        let n=nodes.len();
        if n==0||n>MAX_BATCH { return Err(GraphError::InvalidNode); }
        if std::mem::size_of::<I>()>super::MAX_PAYLOAD_BYTES || n.checked_mul(std::mem::size_of::<Node<I>>()).is_none_or(|bytes|bytes>super::MAX_POOL_BYTES) { return Err(GraphError::Allocation); }
        for (i,node) in nodes.iter().enumerate(){
            if node.dependencies().iter().any(|&d|usize::from(d)>=n||usize::from(d)==i) {
                return Err(GraphError::InvalidDependency);
            }
        }
        let mut owned=Vec::new();let mut order=Vec::new();let mut ends=Vec::new();
        owned.try_reserve_exact(n).map_err(|_|GraphError::Allocation)?;
        order.try_reserve_exact(n).map_err(|_|GraphError::Allocation)?;
        ends.try_reserve_exact(n).map_err(|_|GraphError::Allocation)?;
        owned.extend_from_slice(nodes);
        let mut done=[false;MAX_BATCH];let mut max_wave=0;
        while order.len()<n {
            let start=order.len();
            for (i,node) in nodes.iter().enumerate(){
                if !done[i]&&node.dependencies().iter().all(|&d|done[usize::from(d)]) {
                    order.push(i);
                }
            }
            if start==order.len(){return Err(GraphError::Cycle);}
            for &i in &order[start..] {done[i]=true;}
            max_wave=max_wave.max(order.len()-start);
            ends.push(order.len());
        }
        Ok(Self{nodes:owned,order,ends,max_wave})
    }
    pub fn waves(&self)->usize {self.ends.len()}
    pub fn max_wave(&self)->usize{self.max_wave}
    fn wave(&self,i:usize)->&[usize] {
        let start=if i==0{0}else{self.ends[i-1]};
        &self.order[start..self.ends[i]]
    }
}
/// Builder receives only declared predecessor values, in declared order.
/// It must be deterministic, bounded, pure and allocation-free in frame use.
pub type Build<I,O>=fn(I,&[O])->Result<I,JobError>;
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Progress { Pending, WaveComplete, Complete }
#[derive(Clone,Copy)]
enum State{
    Idle,
    Running{ticket:WorkTicket,pool:u64,lane:Lane,wave:usize,batch:Option<BatchHandle>},
    Cancelling{ticket:WorkTicket,pool:u64,batch:BatchHandle},
    Complete{ticket:WorkTicket,pool:u64},
}
/// Drop invalidates the lease without blocking. Pool admission/reconciliation
/// and workers reclaim abandoned batches only after claimed work returns.
#[must_use]
pub struct Graph<I:Copy+Send+'static,O:Copy+Default+Send+'static> {
    plan:Plan<I>,
    build:Build<I,O>,
    state:State,
    values:Vec<Option<O>>,
    inputs:Vec<I>,
    scratch:Vec<O>,
    prepared:bool,
    lease:Arc<AtomicU64>,
    epoch:u64,
    _owner:PhantomData<Rc<()>>,
}
impl<I:Copy+Send+'static,O:Copy+Default+Send+'static> Graph<I,O> {
    pub fn new(plan:Plan<I>,build:Build<I,O>)->Result<Self,GraphError>{
        // This reference implementation bounds per-graph inline storage. No
        // heap owned through payloads is accepted by the Copy value contract.
        if std::mem::size_of::<O>()>super::MAX_PAYLOAD_BYTES {return Err(GraphError::Allocation);}
        let bytes=plan.nodes.len().checked_mul(std::mem::size_of::<Node<I>>() + std::mem::size_of::<Option<O>>() + 2*std::mem::size_of::<usize>())
            .and_then(|n|n.checked_add(plan.max_wave.checked_mul(std::mem::size_of::<I>())?))
            .and_then(|n|n.checked_add(plan.max_wave.checked_mul(std::mem::size_of::<O>())?))
            .ok_or(GraphError::Allocation)?;
        if bytes>super::MAX_POOL_BYTES{return Err(GraphError::Allocation);}
        let mut values=Vec::new();let mut inputs=Vec::new();let mut scratch=Vec::new();
        values.try_reserve_exact(plan.nodes.len()).map_err(|_|GraphError::Allocation)?;
        inputs.try_reserve_exact(plan.max_wave).map_err(|_|GraphError::Allocation)?;
        scratch.try_reserve_exact(plan.max_wave).map_err(|_|GraphError::Allocation)?;
        values.resize(plan.nodes.len(),None);
        Ok(Self{plan,build,state:State::Idle,values,inputs,scratch,prepared:false,lease:Arc::new(AtomicU64::new(0)),epoch:0,_owner:PhantomData})
    }
    pub fn start(&mut self,pool:&Pool<I,O>,runtime:&Runtime,lane:Lane)->Result<(),GraphError>{
        if !matches!(self.state,State::Idle){return Err(GraphError::AlreadyRunning);}
        let ticket=runtime.admit_work().ok_or(GraphError::Pool(Error::Blocked))?;
        {
            let s=pool.lock().map_err(GraphError::Pool)?;
            if s.closed {return Err(GraphError::Pool(Error::Closed));}
            if self.plan.max_wave>s.lanes[lane.index()].limit {return Err(GraphError::Pool(Error::InvalidConfig));}
        }
        self.epoch=self.epoch.checked_add(1).ok_or(GraphError::Pool(Error::Overflow))?;
        self.lease.store(self.epoch,Ordering::Release);
        self.values.fill(None);self.inputs.clear();self.scratch.clear();self.prepared=false;
        self.state=State::Running{ticket,pool:pool.id,lane,wave:0,batch:None};Ok(())
    }
    fn reset(&mut self){
        self.lease.store(0,Ordering::Release);
        self.state=State::Idle;self.prepared=false;self.inputs.clear();self.scratch.clear();
        self.values.fill(None);
    }
    fn stale(&mut self,pool:&mut Pool<I,O>,runtime:&Runtime)->Result<Progress,GraphError>{
        // If the owner has already reaped a stale lane, reconcile is harmless.
        // Never forget a live batch solely on a contested lock.
        pool.try_reconcile(runtime).map_err(GraphError::Pool)?;
        self.reset();Err(GraphError::Stale)
    }
    /// One bounded owner action per poll: prepare/submit a wave OR harvest it.
    /// Busy/Full/Pending are explicit retry states; no worker waits on a dependency.
    pub fn advance(&mut self,pool:&mut Pool<I,O>,runtime:&Runtime)->Result<Progress,GraphError>{
        match self.state {
            State::Idle=>Err(GraphError::NotRunning),
            State::Complete{ticket,pool:id}=>{
                if pool.id!=id{return Err(GraphError::WrongPool);}
                if !runtime.accepts(ticket){return self.stale(pool,runtime);}
                if pool.lock().map_err(GraphError::Pool)?.closed { self.reset();return Err(GraphError::Pool(Error::Closed)); }
                Ok(Progress::Complete)
            }
            State::Cancelling{ticket,pool:id,batch}=>{
                if pool.id!=id{return Err(GraphError::WrongPool);}
                if !runtime.accepts(ticket){return self.stale(pool,runtime);}
                match pool.try_take(runtime,batch,&mut self.scratch){
                    Err(Error::Busy)=>Err(GraphError::Pool(Error::Busy)),
                    Err(Error::Pending)=>Ok(Progress::Pending),
                    Err(Error::Job(JobError::Cancelled))=>{self.reset();Err(GraphError::Cancelled)}
                    Err(e)=>{self.reset();Err(GraphError::Pool(e))}
                    Ok(())=>{self.reset();Err(GraphError::Pool(Error::Fault))}
                }
            }
            State::Running{ticket,pool:id,lane,wave,batch}=>{
                if pool.id!=id{return Err(GraphError::WrongPool);}
                if !runtime.accepts(ticket){return self.stale(pool,runtime);}
                if let Some(h)=batch {
                    match pool.try_take(runtime,h,&mut self.scratch) {
                        Err(Error::Pending)=>return Ok(Progress::Pending),
                        Err(Error::Busy)=>return Err(GraphError::Pool(Error::Busy)),
                        Err(e)=>{self.reset();return Err(GraphError::Pool(e));}
                        Ok(())=>{}
                    }
                    for (&index,&value) in self.plan.wave(wave).iter().zip(&self.scratch){
                        self.values[index]=Some(value);
                    }
                    self.prepared=false;
                    if wave+1==self.plan.waves(){
                        self.state=State::Complete{ticket,pool:id};
                        Ok(Progress::Complete)
                    }else{
                        self.state=State::Running{ticket,pool:id,lane,wave:wave+1,batch:None};
                        Ok(Progress::WaveComplete)
                    }
                }else{
                    if !self.prepared {
                        self.inputs.clear();
                        // O is an inline value; bounded dependency scratch lives on stack.
                        for &index in self.plan.wave(wave){
                            let node=&self.plan.nodes[index];
                            let mut deps=[O::default();MAX_DEPS];
                            for (i,&d) in node.dependencies().iter().enumerate(){
                                let Some(value)=self.values[usize::from(d)] else{
                                    self.reset();return Err(GraphError::Pool(Error::Fault));
                                };
                                deps[i]=value;
                            }
                            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(||(self.build)(node.input,&deps[..node.len]))).unwrap_or(Err(JobError::Panicked)){
                                Ok(input)=>self.inputs.push(input),
                                Err(e)=>{self.reset();return Err(GraphError::Build(e));}
                            }
                        }
                        self.scratch.resize(self.inputs.len(),O::default());
                        self.prepared=true;
                    }
                    match pool.try_submit_leased(runtime,lane,&self.inputs,Some((Arc::clone(&self.lease),self.epoch))){
                        Ok(h)=>{
                            self.state=State::Running{ticket,pool:id,lane,wave,batch:Some(h)};
                            Ok(Progress::Pending)
                        }
                        Err(e @ (Error::Busy|Error::Full))=>Err(GraphError::Pool(e)),
                        Err(e)=>{self.reset();Err(GraphError::Pool(e))}
                    }
                }
            }
        }
    }
    /// Cancelling an admitted wave retains its slots until completion. Results
    /// from all earlier waves remain private and are discarded, never published.
    pub fn cancel(&mut self,pool:&mut Pool<I,O>)->Result<(),GraphError>{
        match self.state{
            State::Idle=>Err(GraphError::NotRunning),
            State::Running{ticket,pool:id,batch:Some(batch),..}=>{
                if id!=pool.id{return Err(GraphError::WrongPool);}
                pool.try_cancel(batch).map_err(GraphError::Pool)?;
                self.state=State::Cancelling{ticket,pool:id,batch};Ok(())
            }
            State::Cancelling{pool:id,..}=>{
                if id!=pool.id{Err(GraphError::WrongPool)}else{Ok(())}
            }
            State::Running{pool:id,..}|State::Complete{pool:id,..}=>{
                if id!=pool.id{return Err(GraphError::WrongPool);}
                self.reset();Ok(())
            }
        }
    }
    /// Only complete graphs publish, in original node order, while the
    /// original runtime ticket is still valid. Failure leaves out unchanged.
    pub fn take(&mut self,pool:&Pool<I,O>,runtime:&Runtime,out:&mut [O])->Result<(),GraphError>{
        let State::Complete{ticket,pool:id}=self.state else{return Err(GraphError::NotComplete);};
        if pool.id!=id{return Err(GraphError::WrongPool);}
        if !runtime.accepts(ticket){self.reset();return Err(GraphError::Stale);}
        if pool.lock().map_err(GraphError::Pool)?.closed {self.reset();return Err(GraphError::Pool(Error::Closed));}
        if out.len()!=self.values.len(){return Err(GraphError::OutputSize);}
        if self.values.iter().any(Option::is_none){self.reset();return Err(GraphError::Pool(Error::Fault));}
        for (dst,value) in out.iter_mut().zip(&self.values){if let Some(v)=value{*dst=*v;}}
        self.reset();Ok(())
    }
}

impl<I:Copy+Send+'static,O:Copy+Default+Send+'static> Drop for Graph<I,O>{
    fn drop(&mut self){self.lease.store(0,Ordering::Release);}
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::super::Event;
    use std::{sync::atomic::{AtomicBool,Ordering},thread,time::{Duration,Instant}};
    fn runtime()->Runtime{let mut r=Runtime::new().unwrap();r.transition(Event::Ready).unwrap();r.transition(Event::BecomeActive).unwrap();r}
    fn kernel(x:u32,c:&AtomicBool)->Result<u32,JobError>{if c.load(Ordering::Acquire){Err(JobError::Cancelled)}else{Ok(x*2)}}
    fn build(x:u32,parents:&[u32])->Result<u32,JobError>{Ok(x+parents.iter().sum::<u32>())}
    fn drive(g:&mut Graph<u32,u32>,p:&mut Pool<u32,u32>,r:&Runtime)->Result<(),GraphError>{
        let until=Instant::now()+Duration::from_secs(5);
        loop{
            match g.advance(p,r){
                Ok(Progress::Complete)=>return Ok(()),
                Ok(_)|Err(GraphError::Pool(Error::Busy|Error::Full)) if Instant::now()<until=>thread::sleep(Duration::from_micros(100)),
                Ok(_)=>panic!("graph timed out"),
                Err(e)=>return Err(e),
            }
        }
    }
    fn retry<T>(mut f:impl FnMut()->Result<T,GraphError>)->Result<T,GraphError>{
        let until=Instant::now()+Duration::from_secs(5);
        loop {match f(){Err(GraphError::Pool(Error::Busy)) if Instant::now()<until=>thread::sleep(Duration::from_micros(100)),v=>return v}}
    }
    fn plan()->Plan<u32>{
        Plan::new(&[Node::new(1,&[1,2]).unwrap(),Node::new(2,&[3]).unwrap(),Node::new(3,&[]).unwrap(),Node::new(4,&[]).unwrap()]).unwrap()
    }
    #[test] fn cycle_and_invalid_dependencies(){
        assert!(matches!(Node::new(1,&[0,0]),Err(GraphError::InvalidDependency)));
        assert!(matches!(Plan::new(&[Node::new(1,&[0]).unwrap()]),Err(GraphError::InvalidDependency)));
        assert!(matches!(Plan::new(&[Node::new(1,&[2]).unwrap()]),Err(GraphError::InvalidDependency)));
        assert!(matches!(Plan::new(&[Node::new(1,&[1]).unwrap(),Node::new(2,&[0]).unwrap()]),Err(GraphError::Cycle)));
    }
    #[test] fn stable_dependency_waves_and_atomic_take(){
        let r=runtime();let mut p=Pool::new(2,4,4,kernel).unwrap();
        let plan=plan();assert_eq!(plan.waves(),3);assert_eq!(plan.max_wave(),2);
        assert_eq!(plan.wave(0),&[2,3]);assert_eq!(plan.wave(1),&[1]);assert_eq!(plan.wave(2),&[0]);
        let mut g=Graph::new(plan,build).unwrap();let mut out=[99;4];
        retry(||g.start(&p,&r,Lane::Frame)).unwrap();assert_eq!(retry(||g.take(&p,&r,&mut out)),Err(GraphError::NotComplete));assert_eq!(out,[99;4]);
        drive(&mut g,&mut p,&r).unwrap();
        assert_eq!(retry(||g.take(&p,&r,&mut out[..1])),Err(GraphError::OutputSize));
        retry(||g.take(&p,&r,&mut out)).unwrap();assert_eq!(out,[54,20,6,8]);
        assert_eq!(retry(||g.take(&p,&r,&mut out)),Err(GraphError::NotComplete));
        retry(||g.start(&p,&r,Lane::Streaming)).unwrap();drive(&mut g,&mut p,&r).unwrap();retry(||g.take(&p,&r,&mut out)).unwrap();assert_eq!(out,[54,20,6,8]);
    }
    #[test] fn stale_complete_graph_never_publishes(){
        let mut r=runtime();let mut p=Pool::new(2,4,4,kernel).unwrap();let mut g=Graph::new(plan(),build).unwrap();
        retry(||g.start(&p,&r,Lane::Frame)).unwrap();drive(&mut g,&mut p,&r).unwrap();
        let t=r.begin_world_transition().unwrap();r.finish_world_transition(&t).unwrap();
        let mut out=[99;4];assert_eq!(retry(||g.take(&p,&r,&mut out)),Err(GraphError::Stale));assert_eq!(out,[99;4]);
    }
    #[test] fn wrong_pool_and_pre_admission_cancel(){
        let r=runtime();let mut p=Pool::new(1,4,4,kernel).unwrap();let mut q=Pool::new(1,4,4,kernel).unwrap();
        let mut g=Graph::new(plan(),build).unwrap();retry(||g.start(&p,&r,Lane::Frame)).unwrap();
        assert_eq!(g.advance(&mut q,&r),Err(GraphError::WrongPool));
        g.cancel(&mut p).unwrap();assert_eq!(g.advance(&mut p,&r),Err(GraphError::NotRunning));
    }
    #[test] fn shutdown_blocks_completed_graph_publication(){
        let r=runtime();let mut p=Pool::new(2,4,4,kernel).unwrap();
        let mut g=Graph::new(plan(),build).unwrap();
        retry(||g.start(&p,&r,Lane::Frame)).unwrap();drive(&mut g,&mut p,&r).unwrap();
        retry(||p.try_shutdown().map_err(GraphError::Pool)).unwrap();
        let mut out=[99;4];assert_eq!(retry(||g.take(&p,&r,&mut out)),Err(GraphError::Pool(Error::Closed)));
        assert_eq!(out,[99;4]);
        assert_eq!(retry(||g.start(&p,&r,Lane::Frame)),Err(GraphError::Pool(Error::Closed)));
    }
    #[test] fn rejects_wave_larger_than_lane_before_start(){
        let r=runtime();let p=Pool::new(1,1,1,kernel).unwrap();let mut g=Graph::new(plan(),build).unwrap();
        assert_eq!(retry(||g.start(&p,&r,Lane::Frame)),Err(GraphError::Pool(Error::InvalidConfig)));
    }
    #[test] fn abandoned_graph_does_not_wedge_lane(){
        let r=runtime();let mut p=Pool::new(2,4,4,kernel).unwrap();
        let mut g=Graph::new(plan(),build).unwrap();
        retry(||g.start(&p,&r,Lane::Frame)).unwrap();
        retry(||g.advance(&mut p,&r)).unwrap();drop(g);
        let until=Instant::now()+Duration::from_secs(3);
        let h=loop{match p.try_submit(&r,Lane::Frame,&[7]){
            Ok(h)=>break h,Err(Error::Busy|Error::Full) if Instant::now()<until=>thread::yield_now(),e=>panic!("admission {e:?}")
        }};
        let mut out=[0];loop{match p.try_take(&r,h,&mut out){
            Ok(())=>break,Err(Error::Busy|Error::Pending) if Instant::now()<until=>thread::yield_now(),e=>panic!("take {e:?}")
        }}assert_eq!(out,[14]);
    }
    #[test] fn build_error_discards_earlier_waves(){
        fn bad(x:u32,p:&[u32])->Result<u32,JobError>{if !p.is_empty(){Err(JobError::Failed)}else{Ok(x)}}
        let r=runtime();let mut p=Pool::new(2,4,4,kernel).unwrap();let mut g=Graph::new(plan(),bad).unwrap();
        retry(||g.start(&p,&r,Lane::Frame)).unwrap();assert_eq!(drive(&mut g,&mut p,&r),Err(GraphError::Build(JobError::Failed)));
        let mut out=[99;4];assert_eq!(retry(||g.take(&p,&r,&mut out)),Err(GraphError::NotComplete));assert_eq!(out,[99;4]);
    }
}
