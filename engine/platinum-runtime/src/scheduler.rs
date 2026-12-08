//! Stage 1.3 A: bounded two-lane executor for independent, owned-value batches.
//! No authoritative gameplay mutation, dependency graph or native QoS selection here.
use super::{Runtime, WorkTicket};
use std::{
    marker::PhantomData, rc::Rc,
    sync::{Arc, Condvar, Mutex, MutexGuard, TryLockError,
           atomic::{AtomicBool, AtomicU64, Ordering}},
    thread::{self, JoinHandle},
};

static NEXT_POOL: AtomicU64 = AtomicU64::new(1);
pub const MAX_BATCH: usize = 256;
pub const MAX_WORKERS: usize = 4;
/// Provisional isolated pool inline slot budget, not total engine memory.
pub const MAX_POOL_BYTES: usize = 256 * 1024;
pub mod graph;
pub mod workload;
pub mod policy;
pub const MAX_CHUNK:usize=4;
/// Compact inline descriptors only; bulk data belongs in Stage 1.4 buffers.
pub const MAX_PAYLOAD_BYTES:usize=256;
const FOREGROUND_BURST: u8 = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Lane { Frame, Streaming }
impl Lane {
    fn index(self) -> usize { match self { Self::Frame => 0, Self::Streaming => 1 } }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BatchHandle {
    pool: u64, id: u64, ticket: WorkTicket, lane: Lane,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JobError { Cancelled, Failed, Panicked }
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidConfig, Allocation, Spawn, Busy, Full, Blocked, Closed, Overflow,
    InvalidHandle, Stale, Pending, OutputSize, Job(JobError), Fault,
}

/// A job is an owned value, not a borrowed world or a per-job allocated closure.
/// The caller must bound its computation and check cancellation at suitable
/// intervals. Copy does not by itself guarantee purity or bounded CPU time.
pub type Kernel<I,O> = fn(I, &AtomicBool) -> Result<O,JobError>;
/// Optional immutable batch-scoped backing storage, shared once per claim.
pub type Context=dyn std::any::Any+Send+Sync;

struct Entry<I,O> { input: I, result: Option<Result<O,JobError>> }
struct Batch<I,O> {
    handle: Option<BatchHandle>,
    entries: Vec<Entry<I,O>>,
    limit: usize,
    next: usize,
    finished: usize,
    cancelled: bool,
    lease:Option<(Arc<AtomicU64>,u64)>,
    context:Option<Arc<Context>>,
}
impl<I,O> Batch<I,O> {
    fn new(limit: usize) -> Result<Self,Error> {
        let mut entries=Vec::new();
        entries.try_reserve_exact(limit).map_err(|_|Error::Allocation)?;
        Ok(Self { handle:None, entries, limit, next:0, finished:0, cancelled:false, lease:None,context:None })
    }
    fn abandoned(&self)->bool{self.lease.as_ref().is_some_and(|(epoch,id)|epoch.load(Ordering::Acquire)!=*id)}
    fn ready(&self) -> bool {
        self.handle.is_some() && !self.cancelled && self.next < self.entries.len()
    }
    fn done(&self) -> bool { self.finished == self.entries.len() }
    fn clear(&mut self) {
        debug_assert!(self.done());
        self.handle=None; self.lease=None; self.context=None; self.entries.clear(); self.next=0; self.finished=0; self.cancelled=false;
    }
    fn cancel(&mut self, flag: &AtomicBool) {
        if self.handle.is_none() || self.cancelled { return; }
        flag.store(true, Ordering::Release);
        self.cancelled=true;
        // Unclaimed inputs are canceled immediately. Claimed slots remain
        // reserved until their workers have published completion.
        self.finished += self.entries.len() - self.next;
        self.next=self.entries.len();
    }
}
struct State<I,O> {
    lanes: [Batch<I,O>;2],
    foreground_streak: u8,
    closed: bool,
    worker_limit:usize,
    chunk:usize,
    thermal_limit:usize,
    streaming_allowed:bool,
}
impl<I,O> State<I,O> {
    fn reap_abandoned(&mut self,cancel:&[AtomicBool;2]){
        for (i,b) in self.lanes.iter_mut().enumerate(){if b.abandoned(){b.cancel(&cancel[i]);if b.done(){b.clear();}}}
    }
    fn choose(&mut self) -> Option<usize> {
        let frame=self.lanes[0].ready();
        let stream=self.lanes[1].ready();
        if frame && (!stream || self.foreground_streak < FOREGROUND_BURST) {
            self.foreground_streak=(self.foreground_streak+1).min(FOREGROUND_BURST);
            Some(0)
        } else if stream {
            self.foreground_streak=0; Some(1)
        } else { None }
    }
}
struct Shared<I,O> {
    state: Mutex<State<I,O>>,
    wake: [Condvar;MAX_WORKERS],
    completed: Condvar,
    diagnostics:bool,
    idle_waits: AtomicU64,
    idle_returns: AtomicU64,
    claims: [AtomicU64;2],
    claim_groups:AtomicU64,
    cancel: [AtomicBool;2],
}
/// Owner confined. Startup and Drop are control-plane operations, not frame-loop
/// calls. All normal owner methods use try_lock; Busy is explicit backpressure.
pub struct Pool<I:Copy+Send+'static,O:Copy+Send+'static> {
    shared: Arc<Shared<I,O>>,
    threads: Vec<JoinHandle<()>>,
    id: u64,
    next_id: u64,
    _owner: PhantomData<Rc<()>>,
}

fn worker<I:Copy+Send+'static,O:Copy+Send+'static,K:FnMut(I,&AtomicBool,Option<&Context>)->Result<O,JobError>>(shared: Arc<Shared<I,O>>,worker_index:usize,mut kernel:K) {
    loop {
        let mut inputs:[Option<I>;MAX_CHUNK]=[None;MAX_CHUNK];
        let (lane,start,count,context)={
            let Ok(mut state)=shared.state.lock() else { return; };
            loop {
                if state.closed { return; }
                state.reap_abandoned(&shared.cancel);
                if worker_index<state.worker_limit.min(state.thermal_limit) {
                    if let Some(lane)=state.choose() {
                        // Keep mixed-lane claims and streaming claims at one job:
                        // frame bursts retain the old fairness unit and newly
                        // admitted frame work never waits behind a streaming chunk.
                        let chunk=if lane==1||state.lanes[1].ready(){1}else{state.chunk};
                        let b=&mut state.lanes[lane];
                        let start=b.next;
                        let count=chunk.min(b.entries.len()-start);
                        for (dst,entry) in inputs[..count].iter_mut().zip(&b.entries[start..start+count]){
                            *dst=Some(entry.input);
                        }
                        b.next+=count;
                        if shared.diagnostics {
                            shared.claims[lane].fetch_add(count as u64,Ordering::Relaxed);
                            shared.claim_groups.fetch_add(1,Ordering::Relaxed);
                        }
                        break (lane,start,count,b.context.clone());
                    }
                }
                if shared.diagnostics {shared.idle_waits.fetch_add(1,Ordering::Relaxed);}
                state=match shared.wake[worker_index].wait(state) { Ok(s)=>s,Err(_)=>return };
                if shared.diagnostics {shared.idle_returns.fetch_add(1,Ordering::Relaxed);}
            }
        };
        let flag=&shared.cancel[lane];
        let mut results:[Option<Result<O,JobError>>;MAX_CHUNK]=[None;MAX_CHUNK];
        for (slot,input) in results[..count].iter_mut().zip(inputs[..count].iter().copied()){
            *slot=Some(if flag.load(Ordering::Acquire) { Err(JobError::Cancelled) } else if let Some(input)=input{
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| kernel(input,flag,context.as_deref())))
                    .unwrap_or(Err(JobError::Panicked))
            }else{Err(JobError::Failed)});
        }
        // Batch still owns its context; release the claim before publishing.
        drop(context);
        let Ok(mut state)=shared.state.lock() else { return; };
        let b=&mut state.lanes[lane];
        debug_assert!(b.handle.is_some());
        for (entry,result) in b.entries[start..start+count].iter_mut().zip(results[..count].iter().copied()){
            debug_assert!(entry.result.is_none());
            entry.result=Some(if b.cancelled{Err(JobError::Cancelled)}else{result.unwrap_or(Err(JobError::Failed))});
        }
        b.finished+=count;
        let done=b.done();
        state.reap_abandoned(&shared.cancel);
        if done { drop(state); shared.completed.notify_all(); }
    }
}
impl<I:Copy+Send+'static,O:Copy+Send+'static> Pool<I,O> {
    pub fn new(workers: usize, frame_capacity: usize, streaming_capacity: usize, kernel: Kernel<I,O>) -> Result<Self,Error> {
        Self::configured(workers,frame_capacity,streaming_capacity,kernel,1,true)
    }
    /// Chunk and counter settings are explicit; production can disable diagnostics.
    pub fn configured(workers:usize,frame_capacity:usize,streaming_capacity:usize,kernel:Kernel<I,O>,chunk:usize,diagnostics:bool)->Result<Self,Error>{
        Self::configured_with_workers(workers,frame_capacity,streaming_capacity,chunk,diagnostics,|_|Ok(kernel))
    }
    /// Control-plane factory creates each worker's immutable data leases and
    /// private reusable scratch exactly once, before any threads start. Factory
    /// errors roll back all contexts. No per-job closures, heap growth or extra
    /// synchronization introduced by dispatch. Kernels must remain bounded,
    /// pure with respect to authoritative state and cancellation-aware. Mutable
    /// scratch must be reinitialized as necessary after a recovered panic.
    pub fn configured_with_workers<K,F>(workers:usize,frame_capacity:usize,streaming_capacity:usize,chunk:usize,diagnostics:bool,mut factory:F)->Result<Self,Error>
    where K:FnMut(I,&AtomicBool)->Result<O,JobError>+Send+'static,F:FnMut(usize)->Result<K,Error>{
        Self::configured_with_context_workers(workers,frame_capacity,streaming_capacity,chunk,diagnostics,|i|{
            let mut kernel=factory(i)?;
            Ok(move|input:I,flag:&AtomicBool,_:Option<&Context>|kernel(input,flag))
        })
    }
    /// Optional dynamic batch context; old kernels retain their original API.
    /// Keep a ring/cache owner of backing storage during dispatch to avoid
    /// final allocation destruction inside the batch-clear critical section.
    pub fn configured_with_context_workers<K,F>(workers:usize,frame_capacity:usize,streaming_capacity:usize,chunk:usize,diagnostics:bool,mut factory:F)->Result<Self,Error>
    where K:FnMut(I,&AtomicBool,Option<&Context>)->Result<O,JobError>+Send+'static,F:FnMut(usize)->Result<K,Error>{
        if !(1..=MAX_CHUNK).contains(&chunk)|| !(1..=MAX_WORKERS).contains(&workers) ||
            !(1..=MAX_BATCH).contains(&frame_capacity) ||
            !(1..=MAX_BATCH).contains(&streaming_capacity) { return Err(Error::InvalidConfig); }
        let bytes=(frame_capacity+streaming_capacity).checked_mul(std::mem::size_of::<Entry<I,O>>()).ok_or(Error::Allocation)?;
        if bytes>MAX_POOL_BYTES || std::mem::size_of::<I>()>MAX_PAYLOAD_BYTES || std::mem::size_of::<O>()>MAX_PAYLOAD_BYTES { return Err(Error::Allocation); }
        let id=NEXT_POOL.try_update(Ordering::Relaxed,Ordering::Relaxed,|n| n.checked_add(1)).map_err(|_|Error::Overflow)?;
        let shared=Arc::new(Shared {
            state:Mutex::new(State { lanes:[Batch::new(frame_capacity)?,Batch::new(streaming_capacity)?],foreground_streak:0,closed:false,worker_limit:workers,chunk,thermal_limit:workers,streaming_allowed:true }),
            wake:std::array::from_fn(|_|Condvar::new()), completed:Condvar::new(), diagnostics, claim_groups:AtomicU64::new(0), idle_waits:AtomicU64::new(0), idle_returns:AtomicU64::new(0), claims:[AtomicU64::new(0),AtomicU64::new(0)], cancel:[AtomicBool::new(false),AtomicBool::new(false)],
        });
        let mut threads=Vec::new();
        threads.try_reserve_exact(workers).map_err(|_|Error::Allocation)?;
        let mut kernels=Vec::new();
        kernels.try_reserve_exact(workers).map_err(|_|Error::Allocation)?;
        for n in 0..workers{kernels.push(factory(n)?);}
        for (n,kernel) in kernels.into_iter().enumerate() {
            let s=Arc::clone(&shared);
            match thread::Builder::new().name(format!("platinum-{n}")).spawn(move || worker(s,n,kernel)) {
                Ok(t)=>threads.push(t),
                Err(_)=>{
                    // Startup only; no jobs have been admitted.
                    Self::close_blocking(&shared);
                    for t in threads { let _=t.join(); }
                    return Err(Error::Spawn);
                }
            }
        }
        Ok(Self {shared,threads,id,next_id:1,_owner:PhantomData})
    }
    /// Diagnostic counters only. Relaxed independent snapshots, not a
    /// transactional state view. Count condvar calls/returns, not OS wakeups.
    pub fn diagnostic_counts(&self)->[u64;4]{
        [self.shared.idle_waits.load(Ordering::Relaxed),self.shared.idle_returns.load(Ordering::Relaxed),
         self.shared.claims[0].load(Ordering::Relaxed),self.shared.claims[1].load(Ordering::Relaxed)]
    }
    pub fn diagnostic_claim_groups(&self)->u64{self.shared.claim_groups.load(Ordering::Relaxed)}
    /// Reconfigure only at a drained boundary. No worker creation, teardown,
    /// job cancellation, or policy mutation while either lane is occupied.
    pub fn try_configure_idle(&mut self,worker_limit:usize,chunk:usize)->Result<(),Error>{
        if worker_limit==0||worker_limit>self.threads.len()||!(1..=MAX_CHUNK).contains(&chunk){return Err(Error::InvalidConfig);}
        let mut s=self.lock()?;
        if s.closed{return Err(Error::Closed);}
        s.reap_abandoned(&self.shared.cancel);
        if s.lanes.iter().any(|b|b.handle.is_some()){return Err(Error::Full);}
        s.worker_limit=worker_limit;s.chunk=chunk;
        // No wake necessary while idle: next submit wakes eligible workers.
        Ok(())
    }
    /// Apply independent admission restrictions even while batches are occupied.
    /// Serious cancels streaming, critical cancels both; caller must retain
    /// authoritative inputs for retry. Already claimed kernels cooperate.
    pub fn try_set_thermal(&mut self,thermal:policy::Thermal)->Result<(),Error>{
        let mut s=self.lock()?;
        if s.closed{return Err(Error::Closed);}
        let cap=match thermal{policy::Thermal::Nominal=>self.threads.len(),policy::Thermal::Fair|policy::Thermal::Serious=>2.min(self.threads.len()),policy::Thermal::Critical=>0};
        s.thermal_limit=cap;s.streaming_allowed=matches!(thermal,policy::Thermal::Nominal|policy::Thermal::Fair);
        if !s.streaming_allowed{s.lanes[1].cancel(&self.shared.cancel[1]);}
        if cap==0{s.lanes[0].cancel(&self.shared.cancel[0]);}
        let eligible=s.worker_limit.min(cap);
        drop(s);
        for wake in &self.shared.wake[..eligible]{wake.notify_one();}
        self.shared.completed.notify_all();Ok(())
    }
    pub fn diagnostic_slot_bytes(&self)->Result<usize,Error>{
        let s=self.lock()?;
        Ok(s.lanes.iter().map(|b|b.entries.capacity()*std::mem::size_of::<Entry<I,O>>()).sum())
    }
    fn lock(&self) -> Result<MutexGuard<'_,State<I,O>>,Error> {
        match self.shared.state.try_lock() {
            Ok(s)=>Ok(s),
            Err(TryLockError::WouldBlock)=>Err(Error::Busy),
            Err(TryLockError::Poisoned(_))=>Err(Error::Fault),
        }
    }
    fn close_blocking(shared:&Shared<I,O>) {
        let mut s=shared.state.lock().unwrap_or_else(|p|p.into_inner());
        s.closed=true;
        for i in 0..2 { s.lanes[i].cancel(&shared.cancel[i]); }
        drop(s); for wake in &shared.wake{wake.notify_one();} shared.completed.notify_all();
    }
    /// Cancel stale work and reclaim only fully finished stale lanes. Called
    /// after lifecycle/world change and before admission/harvest each frame.
    /// A Busy return must be retried; harvest independently checks live tickets.
    pub fn try_reconcile(&mut self,runtime:&Runtime) -> Result<(),Error> {
        let mut s=self.lock()?;
        s.reap_abandoned(&self.shared.cancel);
        for i in 0..2 {
            let b=&mut s.lanes[i];
            if b.handle.is_some_and(|h|!runtime.accepts(h.ticket)) {
                b.cancel(&self.shared.cancel[i]);
                if b.done() { b.clear(); }
            }
        }
        Ok(())
    }
    /// All-or-nothing admission. Input is copied into a preallocated lane;
    /// on Busy/Full/Blocked the caller retains every input. One outstanding
    /// batch per lane keeps queue and result memory strictly bounded.
    pub fn try_submit(&mut self,runtime:&Runtime,lane:Lane,inputs:&[I]) -> Result<BatchHandle,Error> {
        self.try_submit_leased(runtime,lane,inputs,None)
    }
    fn try_submit_leased(&mut self,runtime:&Runtime,lane:Lane,inputs:&[I],lease:Option<(Arc<AtomicU64>,u64)>)->Result<BatchHandle,Error>{
        self.submit_inner(runtime,lane,inputs,lease,None)
    }
    pub(crate) fn try_submit_context(&mut self,runtime:&Runtime,lane:Lane,inputs:&[I],context:Arc<Context>)->Result<BatchHandle,Error>{
        self.submit_inner(runtime,lane,inputs,None,Some(context))
    }
    fn submit_inner(&mut self,runtime:&Runtime,lane:Lane,inputs:&[I],lease:Option<(Arc<AtomicU64>,u64)>,context:Option<Arc<Context>>)->Result<BatchHandle,Error>{
        let ticket=runtime.admit_work().ok_or(Error::Blocked)?;
        let id=self.next_id;
        let next=id.checked_add(1).ok_or(Error::Overflow)?;
        let i=lane.index();
        let h=BatchHandle {pool:self.id,id,ticket,lane};
        let eligible={
            let mut s=self.lock()?;
            if s.closed { return Err(Error::Closed); }
            s.reap_abandoned(&self.shared.cancel);
            if s.thermal_limit==0|| (i==1&&!s.streaming_allowed){return Err(Error::Blocked);}
            let eligible=s.worker_limit.min(s.thermal_limit);
            let b=&mut s.lanes[i];
            if inputs.is_empty() || inputs.len()>b.limit { return Err(Error::InvalidConfig); }
            if b.handle.is_some_and(|old|!runtime.accepts(old.ticket)) {
                b.cancel(&self.shared.cancel[i]);
                if b.done() { b.clear(); }
            }
            if b.handle.is_some() { return Err(Error::Full); }
            self.shared.cancel[i].store(false,Ordering::Release);
            b.handle=Some(h);b.lease=lease;b.context=context;
            b.entries.extend(inputs.iter().copied().map(|input|Entry{input,result:None}));
            eligible
        };
        self.next_id=next;
        for wake in &self.shared.wake[..eligible]{wake.notify_one();}
        Ok(h)
    }
    /// Explicit cancellation does not recycle running slots.
    pub fn try_cancel(&mut self,h:BatchHandle) -> Result<(),Error> {
        if h.pool!=self.id { return Err(Error::InvalidHandle); }
        let mut s=self.lock()?;
        let i=h.lane.index();
        let b=&mut s.lanes[i];
        if b.handle!=Some(h) { return Err(Error::InvalidHandle); }
        b.cancel(&self.shared.cancel[i]);
        drop(s); self.shared.completed.notify_all();
        Ok(())
    }
    /// Background coordinator only: wait on the completion predicate with a
    /// bounded timeout. Never call on the game/main frame thread. A notification
    /// before entry is safe; spurious wakeups recheck the predicate. No result
    /// is consumed and runtime admission must still be checked by try_take.
    pub fn wait_ready_background(&self,h:BatchHandle,timeout:std::time::Duration)->Result<(),Error>{
        if h.pool!=self.id {return Err(Error::InvalidHandle);}
        let s=self.shared.state.lock().map_err(|_|Error::Fault)?;
        let (s,_)=self.shared.completed.wait_timeout_while(s,timeout,|s|{
            let b=&s.lanes[h.lane.index()];
            !s.closed && b.handle==Some(h) && !b.done()
        }).map_err(|_|Error::Fault)?;
        if s.closed {return Err(Error::Closed);}
        let b=&s.lanes[h.lane.index()];
        if b.handle!=Some(h){return Err(Error::InvalidHandle);}
        if b.done(){Ok(())}else{Err(Error::Pending)}
    }
    /// Atomic ordered harvest. The caller's output buffer stays untouched on
    /// Pending, Busy, stale/cancelled/failed work or incorrect output length.
    /// A successful handle is consumed; duplicates cannot commit twice.
    pub fn try_take(&mut self,runtime:&Runtime,h:BatchHandle,out:&mut [O]) -> Result<(),Error> {
        if h.pool!=self.id { return Err(Error::InvalidHandle); }
        let mut s=self.lock()?;
        let i=h.lane.index();
        let b=&mut s.lanes[i];
        if b.handle!=Some(h) { return Err(Error::InvalidHandle); }
        if !runtime.accepts(h.ticket) {
            b.cancel(&self.shared.cancel[i]);
            if b.done() { b.clear(); }
            return Err(Error::Stale);
        }
        if !b.done() { return Err(Error::Pending); }
        if b.cancelled { b.clear(); return Err(Error::Job(JobError::Cancelled)); }
        if out.len()!=b.entries.len() { return Err(Error::OutputSize); }
        let failure=b.entries.iter().find_map(|e|match e.result {
            Some(Ok(_))=>None,Some(Err(e))=>Some(Error::Job(e)),None=>Some(Error::Fault),
        });
        if let Some(e)=failure { b.clear(); return Err(e); }
        for (dst,e) in out.iter_mut().zip(&b.entries) {
            if let Some(Ok(value))=e.result { *dst=value; }
        }
        b.clear();
        Ok(())
    }
    /// Stop admission, cancel queued/running work, wake idle workers. Nonblocking
    /// owner-side lock acquisition. Call outside gameplay ownership transitions
    /// or retry Busy. No job can publish to the game after this call succeeds.
    pub fn try_shutdown(&mut self) -> Result<(),Error> {
        let mut s=self.lock()?;
        s.closed=true;
        for i in 0..2 { s.lanes[i].cancel(&self.shared.cancel[i]); }
        drop(s); for wake in &self.shared.wake{wake.notify_one();} self.shared.completed.notify_all(); Ok(())
    }
    /// Join only after all workers report finished, outside the frame loop.
    /// Until then returns Pending. An uncooperative kernel delays teardown.
    pub fn try_join(&mut self) -> Result<(),Error> {
        if !self.lock()?.closed { return Err(Error::Blocked); }
        if self.threads.iter().any(|t|!t.is_finished()) { return Err(Error::Pending); }
        let mut failure=false;
        for t in self.threads.drain(..) { failure |= t.join().is_err(); }
        if failure { Err(Error::Fault) } else { Ok(()) }
    }
}
impl<I:Copy+Send+'static,O:Copy+Send+'static> Drop for Pool<I,O> {
    fn drop(&mut self) {
        // Fallback control-plane close, never join a running kernel in Drop.
        // Workers own Arc; storage lives until they exit. Explicit shutdown/join
        // is mandatory for verified teardown, not merely dropping the handle.
        Self::close_blocking(&self.shared);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::Event;
    use std::time::{Duration,Instant};
    fn active()->Runtime {
        let mut r=Runtime::new().unwrap();
        r.transition(Event::Ready).unwrap();r.transition(Event::BecomeActive).unwrap();r
    }
    fn kernel(x:u32,c:&AtomicBool)->Result<u32,JobError> {
        if c.load(Ordering::Acquire) { return Err(JobError::Cancelled); }
        if x==999 { return Err(JobError::Failed); }
        Ok(x.wrapping_mul(17).wrapping_add(3))
    }
    fn retry<T>(mut f:impl FnMut()->Result<T,Error>)->Result<T,Error>{
        let until=Instant::now()+Duration::from_secs(5);
        loop {
            match f() {
                Err(Error::Busy|Error::Pending) if Instant::now()<until=>thread::sleep(Duration::from_micros(100)),
                r=>return r,
            }
        }
    }
    fn close(p:&mut Pool<u32,u32>) {
        retry(||p.try_shutdown()).unwrap();
        retry(||p.try_join()).unwrap();
    }
    #[test] fn ordered_results_and_duplicate_rejection() {
        let r=active();let mut p=Pool::new(4,64,8,kernel).unwrap();
        let input=[5,2,8,1];let mut output=[0;4];
        let h=retry(||p.try_submit(&r,Lane::Frame,&input)).unwrap();
        retry(||p.try_take(&r,h,&mut output)).unwrap();
        assert_eq!(output,input.map(|x|x*17+3));
        assert_eq!(retry(||p.try_take(&r,h,&mut output)),Err(Error::InvalidHandle));
        close(&mut p);
    }
    #[test] fn capacity_and_wrong_output_do_not_consume() {
        let r=active();let mut p=Pool::new(2,2,2,kernel).unwrap();
        assert_eq!(retry(||p.try_submit(&r,Lane::Frame,&[1,2,3])),Err(Error::InvalidConfig));
        let h=retry(||p.try_submit(&r,Lane::Frame,&[1,2])).unwrap();
        assert_eq!(retry(||p.try_submit(&r,Lane::Frame,&[7])),Err(Error::Full));
        let mut short=[99];
        assert_eq!(retry(||p.try_take(&r,h,&mut short)),Err(Error::OutputSize));
        assert_eq!(short,[99]);
        let mut out=[0;2];retry(||p.try_take(&r,h,&mut out)).unwrap();assert_eq!(out,[20,37]);
        close(&mut p);
    }
    #[test] fn error_never_publishes_partial_results() {
        let r=active();let mut p=Pool::new(2,4,4,kernel).unwrap();
        let h=retry(||p.try_submit(&r,Lane::Frame,&[1,999,2])).unwrap();
        let mut out=[42;3];
        assert_eq!(retry(||p.try_take(&r,h,&mut out)),Err(Error::Job(JobError::Failed)));
        assert_eq!(out,[42;3]);close(&mut p);
    }
    #[test] fn foreign_pool_and_world_ticket_rejected() {
        let mut r=active();let mut p=Pool::new(1,4,4,kernel).unwrap();
        let mut q=Pool::new(1,4,4,kernel).unwrap();
        let h=retry(||p.try_submit(&r,Lane::Frame,&[1])).unwrap();
        assert_eq!(q.try_take(&r,h,&mut [0]),Err(Error::InvalidHandle));
        let t=r.begin_world_transition().unwrap();r.finish_world_transition(&t).unwrap();
        let mut out=[42];assert_eq!(retry(||p.try_take(&r,h,&mut out)),Err(Error::Stale));assert_eq!(out,[42]);
        close(&mut p);close(&mut q);
    }
    #[test] fn lifecycle_gate_and_new_batch() {
        let mut r=active();let mut p=Pool::new(1,4,4,kernel).unwrap();
        let h=retry(||p.try_submit(&r,Lane::Streaming,&[1,2])).unwrap();
        r.transition(Event::ResignActive).unwrap();
        assert_eq!(p.try_submit(&r,Lane::Frame,&[1]),Err(Error::Blocked));
        retry(||p.try_reconcile(&r)).unwrap();
        r.transition(Event::BecomeActive).unwrap();
        let mut out=[99;2];
        let e=retry(||p.try_take(&r,h,&mut out)).unwrap_err();
        assert!(matches!(e,Error::Stale|Error::InvalidHandle));assert_eq!(out,[99;2]);
        let h2=retry(||p.try_submit(&r,Lane::Frame,&[3])).unwrap();
        retry(||p.try_take(&r,h2,&mut out[..1])).unwrap();assert_eq!(out[0],54);
        close(&mut p);
    }
    #[test] fn explicit_cancel_and_stop() {
        let r=active();let mut p=Pool::new(2,32,8,kernel).unwrap();
        let h=retry(||p.try_submit(&r,Lane::Frame,&[2;32])).unwrap();
        retry(||p.try_cancel(h)).unwrap();
        let mut out=[7;32];
        assert_eq!(retry(||p.try_take(&r,h,&mut out)),Err(Error::Job(JobError::Cancelled)));
        assert_eq!(out,[7;32]);
        retry(||p.try_shutdown()).unwrap();
        assert_eq!(retry(||p.try_submit(&r,Lane::Frame,&[1])),Err(Error::Closed));
        retry(||p.try_join()).unwrap();
    }
    #[test] fn fairness_when_both_lanes_ready() {
        let r=active();let t=r.admit_work().unwrap();
        let mut s=State{lanes:[Batch::<u32,u32>::new(4).unwrap(),Batch::new(4).unwrap()],foreground_streak:0,closed:false,worker_limit:1,chunk:1,thermal_limit:1,streaming_allowed:true};
        for (i,b) in s.lanes.iter_mut().enumerate(){
            b.handle=Some(BatchHandle{pool:1,id:i as u64+1,ticket:t,lane:if i==0{Lane::Frame}else{Lane::Streaming}});
            b.entries.extend((0..4).map(|input|Entry{input,result:None}));
        }
        assert_eq!((0..8).map(|_|s.choose().unwrap()).collect::<Vec<_>>(),vec![0,0,0,1,0,0,0,1]);
    }
    #[test] fn serial_parallel_fixture_and_repeated_reuse() {
        let r=active();let input:[u32;64]=std::array::from_fn(|i|i as u32);
        let flag=AtomicBool::new(false);let expected=input.map(|x|kernel(x,&flag).unwrap());
        for workers in 1..=4{
            let mut p=Pool::new(workers,64,64,kernel).unwrap();
            for _ in 0..32 {
                let a=retry(||p.try_submit(&r,Lane::Frame,&input)).unwrap();
                let b=retry(||p.try_submit(&r,Lane::Streaming,&input)).unwrap();
                let mut out=[0;64];retry(||p.try_take(&r,a,&mut out)).unwrap();assert_eq!(out,expected);
                retry(||p.try_take(&r,b,&mut out)).unwrap();assert_eq!(out,expected);
            }
            close(&mut p);
        }
    }
    #[test] fn completion_notification_before_or_after_wait(){
        let r=active();let mut p=Pool::new(2,4,4,kernel).unwrap();
        for _ in 0..64{
            let h=retry(||p.try_submit(&r,Lane::Frame,&[1,2,3,4])).unwrap();
            p.wait_ready_background(h,Duration::from_secs(2)).unwrap();
            p.wait_ready_background(h,Duration::ZERO).unwrap();
            let mut out=[0;4];retry(||p.try_take(&r,h,&mut out)).unwrap();
            assert_eq!(out,[20,37,54,71]);
            assert_eq!(p.wait_ready_background(h,Duration::ZERO),Err(Error::InvalidHandle));
        }
        close(&mut p);
    }
    #[test] fn chunked_remainders_and_diagnostics_switch(){
        let r=active();
        for chunk in 1..=MAX_CHUNK{
            let mut p=Pool::configured(2,64,64,kernel,chunk,true).unwrap();
            let input:[u32;17]=std::array::from_fn(|i|i as u32);
            let h=retry(||p.try_submit(&r,Lane::Frame,&input)).unwrap();
            assert_eq!(retry(||p.try_configure_idle(1,chunk)),Err(Error::Full));
            let mut out=[0;17];retry(||p.try_take(&r,h,&mut out)).unwrap();
            assert_eq!(out,input.map(|v|v*17+3));
            assert_eq!(p.diagnostic_counts()[2],17);
            assert_eq!(p.diagnostic_claim_groups(),17_usize.div_ceil(chunk) as u64);
            retry(||p.try_configure_idle(1,chunk)).unwrap();
            close(&mut p);
        }
        let mut p=Pool::configured(4,8,8,kernel,4,false).unwrap();
        retry(||p.try_configure_idle(2,4)).unwrap();
        let h=retry(||p.try_submit(&r,Lane::Frame,&[1,2,3,4,5])).unwrap();
        let mut out=[0;5];retry(||p.try_take(&r,h,&mut out)).unwrap();
        assert_eq!(out,[20,37,54,71,88]);assert_eq!(p.diagnostic_counts(),[0;4]);
        assert_eq!(p.diagnostic_claim_groups(),0);close(&mut p);
    }
    #[test] fn chunk_failure_never_partially_publishes(){
        let r=active();let mut p=Pool::configured(2,8,8,kernel,4,true).unwrap();
        let h=retry(||p.try_submit(&r,Lane::Frame,&[1,999,2,3,4])).unwrap();
        let mut out=[99;5];assert_eq!(retry(||p.try_take(&r,h,&mut out)),Err(Error::Job(JobError::Failed)));
        assert_eq!(out,[99;5]);close(&mut p);
    }
    #[test] fn thermal_gate_blocks_and_recovers(){
        let r=active();let mut p=Pool::configured(4,8,8,kernel,4,false).unwrap();
        let stream=retry(||p.try_submit(&r,Lane::Streaming,&[1,2,3,4])).unwrap();
        retry(||p.try_set_thermal(policy::Thermal::Serious)).unwrap();
        assert_eq!(retry(||p.try_submit(&r,Lane::Streaming,&[1])),Err(Error::Blocked));
        let mut out=[99;4];assert_eq!(retry(||p.try_take(&r,stream,&mut out)),Err(Error::Job(JobError::Cancelled)));assert_eq!(out,[99;4]);
        let h=retry(||p.try_submit(&r,Lane::Frame,&[1,2,3,4])).unwrap();
        retry(||p.try_set_thermal(policy::Thermal::Critical)).unwrap();
        assert_eq!(retry(||p.try_submit(&r,Lane::Frame,&[1])),Err(Error::Blocked));
        assert_eq!(retry(||p.try_take(&r,h,&mut out)),Err(Error::Job(JobError::Cancelled)));
        retry(||p.try_set_thermal(policy::Thermal::Nominal)).unwrap();
        let h=retry(||p.try_submit(&r,Lane::Frame,&[1,2,3,4])).unwrap();
        retry(||p.try_take(&r,h,&mut out)).unwrap();assert_eq!(out,[20,37,54,71]);close(&mut p);
    }
    #[test] fn checked_batch_identity_exhaustion() {
        let r=active();let mut p=Pool::new(1,1,1,kernel).unwrap();
        p.next_id=u64::MAX;
        assert_eq!(p.try_submit(&r,Lane::Frame,&[1]),Err(Error::Overflow));close(&mut p);
    }
    #[test] fn invalid_configuration_and_idle_shutdown() {
        assert!(matches!(Pool::new(0,1,1,kernel),Err(Error::InvalidConfig)));
        assert!(matches!(Pool::new(1,MAX_BATCH+1,1,kernel),Err(Error::InvalidConfig)));
        let mut p=Pool::new(4,1,1,kernel).unwrap();close(&mut p);
    }
    #[test] fn rejects_excessive_inline_payloads(){
        fn big(x:[u8;8192],_:&AtomicBool)->Result<[u8;8192],JobError>{Ok(x)}
        assert!(matches!(Pool::new(1,1,1,big),Err(Error::Allocation)));
    }
    #[test] fn cancellation_of_claimed_job_reserves_lane_until_completion(){
        use std::sync::atomic::AtomicUsize;
        static ENTER:AtomicUsize=AtomicUsize::new(0);
        static RELEASE:AtomicBool=AtomicBool::new(false);
        fn held(x:u32,c:&AtomicBool)->Result<u32,JobError>{
            if x==42 {
                ENTER.fetch_add(1,Ordering::Release);
                let until=Instant::now()+Duration::from_secs(4);
                while !RELEASE.load(Ordering::Acquire)&&Instant::now()<until{
                    thread::sleep(Duration::from_micros(100));
                }
            }
            if c.load(Ordering::Acquire){Err(JobError::Cancelled)}else{Ok(x)}
        }
        let r=active();let mut p=Pool::configured(1,2,2,held,4,true).unwrap();
        let h=retry(||p.try_submit(&r,Lane::Frame,&[42,7])).unwrap();
        let until=Instant::now()+Duration::from_secs(2);
        while ENTER.load(Ordering::Acquire)==0&&Instant::now()<until{thread::sleep(Duration::from_micros(100));}
        assert_eq!(ENTER.load(Ordering::Acquire),1);
        retry(||p.try_cancel(h)).unwrap();
        assert_eq!(retry(||p.try_submit(&r,Lane::Frame,&[1])),Err(Error::Full));
        let mut out=[99;2];
        // Do not use retry here: the intentionally held worker has not returned.
        let until=Instant::now()+Duration::from_secs(2);
        loop {match p.try_take(&r,h,&mut out){Err(Error::Busy) if Instant::now()<until=>thread::yield_now(),r=>{assert_eq!(r,Err(Error::Pending));break;}}}
        RELEASE.store(true,Ordering::Release);
        assert_eq!(retry(||p.try_take(&r,h,&mut out)),Err(Error::Job(JobError::Cancelled)));
        assert_eq!(out,[99;2]);
        let h2=retry(||p.try_submit(&r,Lane::Frame,&[5])).unwrap();
        retry(||p.try_take(&r,h2,&mut out[..1])).unwrap();assert_eq!(out[0],5);
        close(&mut p);
    }
    #[cfg(panic="unwind")]
    #[test] fn panic_is_failed_batch_on_unwind_build() {
        fn bad(_:u32,_:&AtomicBool)->Result<u32,JobError>{panic!("test kernel")}
        let r=active();let mut p=Pool::new(1,1,1,bad).unwrap();
        let h=retry(||p.try_submit(&r,Lane::Frame,&[1])).unwrap();
        assert_eq!(retry(||p.try_take(&r,h,&mut [0])),Err(Error::Job(JobError::Panicked)));
        close(&mut p);
    }
}
