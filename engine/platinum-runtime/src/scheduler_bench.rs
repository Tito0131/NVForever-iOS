//! Native probe only. Synchronous functions called by a background coordinator.
//! The production runtime owner is not accessed here.
use super::runtime::{Runtime,Event};
use super::runtime::scheduler::{Pool,Lane,Error,JobError};
use super::runtime::scheduler::workload::{compute,fold,MAX_JOBS,MAX_ITERATIONS};
use std::{sync::atomic::{AtomicBool,Ordering},thread,time::{Duration,Instant}};
extern "C" {
    fn platinum_bench_wall_ns()->u64;
    fn platinum_bench_cpu_ns()->u64;
    fn platinum_bench_cancelled()->i32;
    fn platinum_bench_thermal_guard()->i32;
}
fn wall()->u64{unsafe{platinum_bench_wall_ns()}}
fn cpu()->u64{unsafe{platinum_bench_cpu_ns()}}
fn cancelled()->bool{unsafe{platinum_bench_cancelled()!=0}}
const BINS:[u64;12]=[1000,5000,10000,25000,50000,100000,250000,500000,1000000,2000000,5000000,10000000];
#[repr(C)]
#[derive(Clone,Copy,Default)]
pub struct BenchJob{pub status:i32,pub reserved:u32,pub value:u64,pub queue_ns:u64,pub cpu_ns:u64,pub work_ns:u64}
#[derive(Clone,Copy,Default)]
struct Input{seed:u64,iterations:u32,enqueue:u64}
fn run_job(input:Input,flag:&AtomicBool)->Result<BenchJob,JobError>{
    let start=wall();let c0=cpu();
    let Some(value)=compute(input.seed,input.iterations,||flag.load(Ordering::Acquire)||cancelled()) else{return Err(JobError::Cancelled);};
    let c1=cpu();let end=wall();
    if start==u64::MAX||end==u64::MAX||end<start||start<input.enqueue{return Err(JobError::Failed);}
    Ok(BenchJob{status:0,reserved:0,value,queue_ns:start-input.enqueue,work_ns:end-start,
        cpu_ns:if c0==u64::MAX||c1==u64::MAX||c1<c0{u64::MAX}else{c1-c0}})
}
#[no_mangle]
pub extern "C" fn platinum_bench_job(seed:u64,iterations:u32,enqueue:u64)->BenchJob{
    if iterations==0||iterations>MAX_ITERATIONS{return BenchJob{status:-2,..BenchJob::default()};}
    run_job(Input{seed,iterations,enqueue},&AtomicBool::new(false))
        .unwrap_or_else(|e|BenchJob{status:if e==JobError::Cancelled{-1}else{-2},..BenchJob::default()})
}
#[repr(C)]
#[derive(Clone,Copy,Default)]
pub struct BenchStats{
    pub status:i32,pub batches:u32,
    pub jobs:u64,pub digest:u64,pub elapsed_ns:u64,pub coordinator_cpu_ns:u64,
    pub job_cpu_ns:u64,pub cpu_missing:u64,pub work_ns:u64,pub queue_max_ns:u64,
    pub api_ns:u64,pub busy:u64,pub pending:u64,pub batch_max_ns:u64,
    pub histogram:[u64;13],
}
impl BenchStats{
    fn add(&mut self,job:BenchJob){
        self.jobs+=1;self.digest=fold(self.digest,job.value);
        if job.cpu_ns==u64::MAX{self.cpu_missing+=1;}else{self.job_cpu_ns+=job.cpu_ns;}
        self.work_ns+=job.work_ns;self.queue_max_ns=self.queue_max_ns.max(job.queue_ns);
        let bin=BINS.iter().position(|&b|job.queue_ns<=b).unwrap_or(BINS.len());
        self.histogram[bin]+=1;
    }
}
fn delta(start:u64,end:u64)->u64{
    if start==u64::MAX||end==u64::MAX||end<start{u64::MAX}else{end-start}
}
fn add_api(stats:&mut BenchStats,start:u64){
    let d=delta(start,wall());if d!=u64::MAX{stats.api_ns=stats.api_ns.saturating_add(d);}
}
fn check(deadline:Instant)->Result<(),i32>{
    if cancelled(){Err(-1)}else if Instant::now()>=deadline{Err(-3)}else{Ok(())}
}
fn execute(pool:&mut Pool<Input,BenchJob>,runtime:&Runtime,count:usize,iterations:u32,batches:u32,stats:&mut BenchStats)->Result<(),i32>{
    let mut input=[Input::default();MAX_JOBS];let mut output=[BenchJob::default();MAX_JOBS];
    let deadline=Instant::now()+Duration::from_secs(45);
    for batch in 0..batches{
        check(deadline)?;
        if batch%32==0 && unsafe{platinum_bench_thermal_guard()}!=0{return Err(-5);}
        let start=wall();if start==u64::MAX{return Err(-2);}
        for (j,v) in input[..count].iter_mut().enumerate(){*v=Input{seed:u64::from(batch)*64+j as u64+1,iterations,enqueue:start};}
        let h=loop{
            check(deadline)?;let t=wall();let r=pool.try_submit(runtime,Lane::Frame,&input[..count]);add_api(stats,t);
            match r{Ok(h)=>break h,Err(Error::Busy)=>{stats.busy+=1;thread::yield_now();},Err(_)=>return Err(-2)}
        };
        loop{
            check(deadline)?;let t=wall();let r=pool.try_take(runtime,h,&mut output[..count]);add_api(stats,t);
            match r{Ok(())=>break,Err(Error::Busy)=>stats.busy+=1,Err(Error::Pending)=>stats.pending+=1,
                Err(Error::Job(JobError::Cancelled)) if cancelled()=>return Err(-1),Err(_)=>return Err(-2)}
            match pool.wait_ready_background(h,Duration::from_millis(10)) {
                Ok(())|Err(Error::Pending)=>{},Err(_)=>return Err(-2),
            }
        }
        let dt=delta(start,wall());if dt==u64::MAX{return Err(-2);}
        stats.batch_max_ns=stats.batch_max_ns.max(dt);
        for &job in &output[..count]{stats.add(job);}
        stats.batches+=1;
    }
    Ok(())
}
#[no_mangle]
pub extern "C" fn platinum_bench_pool(workers:u32,count:u32,iterations:u32,batches:u32)->BenchStats{
    platinum_bench_pool_config(workers,count,iterations,batches,1,1)
}
#[no_mangle]
pub extern "C" fn platinum_bench_pool_config(workers:u32,count:u32,iterations:u32,batches:u32,chunk:u32,diagnostics:u32)->BenchStats{
    let mut s=BenchStats::default();
    if !(1..=4).contains(&workers)||count==0||count as usize>MAX_JOBS||iterations==0||iterations>MAX_ITERATIONS||batches==0||batches>8192{
        s.status=-2;return s;
    }
    if cancelled(){s.status=-1;return s;}
    let Ok(mut runtime)=Runtime::new()else{s.status=-2;return s;};
    if runtime.transition(Event::Ready).is_err()||runtime.transition(Event::BecomeActive).is_err(){s.status=-2;return s;}
    let Ok(mut pool)=Pool::configured(workers as usize,count as usize,1,run_job,chunk as usize,diagnostics!=0)else{s.status=-2;return s;};
    // Excludes worker creation and teardown; identical job data to native dispatch.
    let start=wall();let c0=cpu();
    s.status=execute(&mut pool,&runtime,count as usize,iterations,batches,&mut s).err().unwrap_or(0);
    s.elapsed_ns=delta(start,wall());s.coordinator_cpu_ns=delta(c0,cpu());
    let _=runtime.transition(Event::Stop);
    let until=Instant::now()+Duration::from_secs(3);
    loop{match pool.try_shutdown(){Ok(())=>break,Err(Error::Busy) if Instant::now()<until=>thread::sleep(Duration::from_micros(100)),_=>{s.status=-4;return s;}}}
    loop{match pool.try_join(){Ok(())=>break,Err(Error::Busy|Error::Pending) if Instant::now()<until=>thread::sleep(Duration::from_micros(100)),_=>{s.status=-4;return s;}}}
    s
}

#[repr(C)]
#[derive(Default)]
pub struct Reliability {
    pub status:i32,pub passed:u32,
    pub idle_elapsed_ns:u64,pub idle_process_cpu_ns:u64,
    pub idle_waits:u64,pub idle_returns:u64,pub idle_claims:u64,
    pub frame_claims:u64,pub stream_claims:u64,pub slot_bytes:u64,
    pub cancellation_ns:u64,pub stale_rejections:u64,
}
extern "C"{fn platinum_bench_process_cpu_ns()->u64;}
static HOLD_ENTERED:AtomicBool=AtomicBool::new(false);
fn reliability_job(input:u64,flag:&AtomicBool)->Result<u64,JobError>{
    if input==u64::MAX{
        HOLD_ENTERED.store(true,Ordering::Release);
        let until=Instant::now()+Duration::from_secs(2);
        while Instant::now()<until{
            if flag.load(Ordering::Acquire)||cancelled(){return Err(JobError::Cancelled);}
            thread::sleep(Duration::from_millis(1));
        }
        return Err(JobError::Failed);
    }
    if flag.load(Ordering::Acquire)||cancelled(){return Err(JobError::Cancelled);}
    Ok(input.wrapping_mul(17).wrapping_add(3))
}
fn retry_control<T>(mut f:impl FnMut()->Result<T,Error>)->Result<T,i32>{
    let until=Instant::now()+Duration::from_secs(3);
    loop{
        if cancelled(){return Err(-1);}
        match f(){
            Ok(v)=>return Ok(v),
            Err(Error::Busy|Error::Pending|Error::Full) if Instant::now()<until=>thread::sleep(Duration::from_micros(100)),
            _=>return Err(-2),
        }
    }
}
fn reliability(pool:&mut Pool<u64,u64>,rt:&mut Runtime,out:&mut Reliability)->Result<(),i32>{
    // Let initial thread startup settle before measuring a quiet interval.
    let settle=Instant::now()+Duration::from_secs(2);
    while pool.diagnostic_counts()[0]<4{
        if cancelled(){return Err(-1);}if Instant::now()>=settle{return Err(-2);}
        thread::sleep(Duration::from_millis(1));
    }
    out.slot_bytes=retry_control(||pool.diagnostic_slot_bytes())? as u64;
    let a=pool.diagnostic_counts();let w0=wall();let c0=unsafe{platinum_bench_process_cpu_ns()};
    for _ in 0..20{if cancelled(){return Err(-1);}thread::sleep(Duration::from_millis(100));}
    let c1=unsafe{platinum_bench_process_cpu_ns()};let w1=wall();let b=pool.diagnostic_counts();
    out.idle_elapsed_ns=delta(w0,w1);out.idle_process_cpu_ns=delta(c0,c1);
    out.idle_waits=b[0].saturating_sub(a[0]);out.idle_returns=b[1].saturating_sub(a[1]);
    out.idle_claims=b[2].saturating_sub(a[2])+b[3].saturating_sub(a[3]);
    if out.idle_claims!=0{return Err(-2);}
    out.passed|=1;
    // Both lanes repeatedly saturated with independent inputs; validate all
    // results and capacity, not real-time fairness under unequal job lengths.
    let input:[u64;64]=std::array::from_fn(|i|i as u64);
    let expected=input.map(|v|v*17+3);
    let mut values=[0_u64;64];
    for _ in 0..64{
        let a=retry_control(||pool.try_submit(rt,Lane::Frame,&input))?;
        let b=retry_control(||pool.try_submit(rt,Lane::Streaming,&input))?;
        retry_control(||pool.wait_ready_background(a,Duration::from_millis(10)))?;
        retry_control(||pool.try_take(rt,a,&mut values))?;
        if values!=expected{return Err(-2);}
        retry_control(||pool.wait_ready_background(b,Duration::from_millis(10)))?;
        retry_control(||pool.try_take(rt,b,&mut values))?;
        if values!=expected{return Err(-2);}
    }
    let counts=pool.diagnostic_counts();out.frame_claims=counts[2];out.stream_claims=counts[3];
    if counts[2]!=4096||counts[3]!=4096{return Err(-2);}
    out.passed|=2;
    // Force claimed work to remain outstanding, then revoke its runtime epoch.
    HOLD_ENTERED.store(false,Ordering::Release);
    let h=retry_control(||pool.try_submit(rt,Lane::Frame,&[u64::MAX;4]))?;
    let until=Instant::now()+Duration::from_secs(2);
    while !HOLD_ENTERED.load(Ordering::Acquire){
        if cancelled(){return Err(-1);}if Instant::now()>=until{return Err(-2);}
        thread::sleep(Duration::from_millis(1));
    }
    let start=wall();
    rt.transition(Event::ResignActive).map_err(|_|-2)?;
    rt.transition(Event::EnterBackground).map_err(|_|-2)?;
    rt.transition(Event::EnterForeground).map_err(|_|-2)?;
    rt.transition(Event::BecomeActive).map_err(|_|-2)?;
    let mut sentinel=[99;4];
    // Stale rejection must never publish a partial batch.
    loop{
        match pool.try_take(rt,h,&mut sentinel){
            Err(Error::Busy) if Instant::now()<until=>thread::yield_now(),
            Err(Error::Stale)=>{out.stale_rejections+=1;break;},
            _=>return Err(-2),
        }
    }
    if sentinel!=[99;4]{return Err(-2);}
    // New admission cannot reuse lane until previously claimed slots return.
    let next=retry_control(||pool.try_submit(rt,Lane::Frame,&[1,2,3,4]))?;
    out.cancellation_ns=delta(start,wall());
    retry_control(||pool.wait_ready_background(next,Duration::from_millis(10)))?;
    retry_control(||pool.try_take(rt,next,&mut sentinel))?;
    if sentinel!=[20,37,54,71]{return Err(-2);}
    out.passed|=4;
    // Completed result must also be rejected after a same-phase world change.
    let h=retry_control(||pool.try_submit(rt,Lane::Streaming,&[1,2,3,4]))?;
    retry_control(||pool.wait_ready_background(h,Duration::from_millis(10)))?;
    let tx=rt.begin_world_transition().map_err(|_|-2)?;
    rt.finish_world_transition(&tx).map_err(|_|-2)?;
    sentinel=[99;4];
    let until=Instant::now()+Duration::from_secs(2);
    loop{
        match pool.try_take(rt,h,&mut sentinel){
            Err(Error::Busy) if Instant::now()<until=>thread::yield_now(),
            Err(Error::Stale)=>{out.stale_rejections+=1;break;},
            _=>return Err(-2),
        }
    }
    if sentinel!=[99;4]{return Err(-2);}
    out.passed|=8;Ok(())
}
#[no_mangle]
pub extern "C" fn platinum_bench_reliability()->Reliability{
    let mut out=Reliability::default();
    let Ok(mut rt)=Runtime::new()else{out.status=-2;return out;};
    if rt.transition(Event::Ready).is_err()||rt.transition(Event::BecomeActive).is_err(){out.status=-2;return out;}
    let Ok(mut pool)=Pool::configured(4,64,64,reliability_job,4,true)else{out.status=-2;return out;};
    out.status=reliability(&mut pool,&mut rt,&mut out).err().unwrap_or(0);
    let _=rt.transition(Event::Stop);
    let until=Instant::now()+Duration::from_secs(3);
    loop{match pool.try_shutdown(){Ok(())=>break,Err(Error::Busy) if Instant::now()<until=>thread::sleep(Duration::from_millis(1)),_=>{out.status=-4;return out;}}}
    loop{match pool.try_join(){Ok(())=>break,Err(Error::Busy|Error::Pending) if Instant::now()<until=>thread::sleep(Duration::from_millis(1)),_=>{out.status=-4;return out;}}}
    out.passed|=16;out
}

use super::runtime::scheduler::policy::{self,Choice,Request,Thermal};
use std::sync::atomic::AtomicUsize;
static ACTIVE_JOBS:AtomicUsize=AtomicUsize::new(0);
static PEAK_JOBS:AtomicUsize=AtomicUsize::new(0);
fn observed_job(input:Input,flag:&AtomicBool)->Result<BenchJob,JobError>{
    let active=ACTIVE_JOBS.fetch_add(1,Ordering::AcqRel)+1;
    PEAK_JOBS.fetch_max(active,Ordering::Relaxed);
    let result=run_job(input,flag);
    ACTIVE_JOBS.fetch_sub(1,Ordering::AcqRel);
    result
}
#[repr(C)]
#[derive(Clone,Copy,Default)]
pub struct AdaptiveCase{
    pub status:i32,pub choice:u32,pub workers:u32,pub chunk:u32,
    pub jobs:u32,pub completed:u32,pub peak:u32,pub reserved:u32,
    pub digest:u64,pub elapsed_ns:u64,pub api_ns:u64,
}
#[repr(C)]
#[derive(Default)]
pub struct AdaptiveReport{
    pub status:i32,pub passed:u32,pub transitions:u64,pub blocked_reconfig:u64,
    pub cases:[AdaptiveCase;9],
}
fn adaptive_execute(pool:&mut Pool<Input,BenchJob>,rt:&Runtime,report:&mut AdaptiveReport)->Result<(),i32>{
    // Synthetic estimates intentionally select each policy branch. They are
    // not a fitted game workload model or measured hardware thermal states.
    let fixtures=[
        (2,256,20_000,100_000,true,Thermal::Nominal,4,1,0,0),
        (16,8192,300_000,500_000,true,Thermal::Nominal,4,2,2,1),
        (64,32768,3_500_000,1_000_000,true,Thermal::Nominal,4,2,4,4),
        (64,32768,3_500_000,1_000_000,true,Thermal::Fair,4,2,2,4),
        (64,32768,3_500_000,1_000_000,true,Thermal::Serious,4,2,2,4),
        (16,8192,300_000,500_000,false,Thermal::Nominal,4,2,2,1),
        (16,8192,300_000,500_000,false,Thermal::Serious,4,0,0,0),
        (64,32768,3_500_000,1_000_000,true,Thermal::Critical,4,0,0,0),
        (64,32768,3_500_000,1_000_000,true,Thermal::Nominal,0,0,0,0),
    ];
    let mut input=[Input::default();MAX_JOBS];let mut output=[BenchJob::default();MAX_JOBS];
    let mut scratch=[BenchJob::default();MAX_JOBS];
    let flag=AtomicBool::new(false);
    // Reuse the same four persistent threads for all 16 rounds.
    for round in 0..16{
        for (i,&(count,iterations,estimate,deadline,frame,thermal,spare,expected,w,c)) in fixtures.iter().enumerate(){
            if cancelled(){return Err(-1);}
            if unsafe{platinum_bench_thermal_guard()}!=0{return Err(-5);}
            let request=Request{jobs:count,estimated_serial_ns:estimate,deadline_ns:deadline,frame_critical:frame,thermal,spare_workers:spare};
            let selected=policy::choose(request);
            let (choice,workers,chunk)=match selected{Choice::Defer=>(0,0,0),Choice::Direct=>(1,0,0),Choice::Pool{workers,chunk}=>(2,workers,chunk),Choice::Dispatch{..}=>return Err(-2)};
            let row=&mut report.cases[i];row.choice=choice;row.workers=workers as u32;row.chunk=chunk as u32;row.jobs=count as u32;
            if (choice,workers,chunk)!=(expected,w,c){row.status=-2;return Err(-2);}
            if ACTIVE_JOBS.load(Ordering::Acquire)!=0{return Err(-2);}
            PEAK_JOBS.store(0,Ordering::Relaxed);
            let start=wall();if start==u64::MAX{return Err(-2);}
            for (j,v) in input[..count].iter_mut().enumerate(){*v=Input{seed:round*64+j as u64+1,iterations,enqueue:start};}
            // Sentinel ensures deferred work leaves output untouched.
            output[..count].fill(BenchJob{value:u64::MAX,..BenchJob::default()});
            match selected{
                Choice::Defer=>{
                    if output[..count].iter().any(|j|j.value!=u64::MAX){return Err(-2);}
                    if PEAK_JOBS.load(Ordering::Relaxed)!=0{return Err(-2);}
                    row.completed+=1;continue;
                }
                Choice::Direct=>{
                    policy::execute_direct(rt,request,observed_job,&input[..count],&mut scratch[..count],&mut output[..count],&flag).map_err(|_|if cancelled(){-1}else{-2})?;
                }
                Choice::Pool{workers,chunk}=>{
                    let t=wall();retry_control(||pool.try_configure_idle(workers,chunk))?;
                    row.api_ns=row.api_ns.saturating_add(delta(t,wall()));report.transitions+=1;
                    let lane=if frame{Lane::Frame}else{Lane::Streaming};
                    let t=wall();let h=retry_control(||pool.try_submit(rt,lane,&input[..count]))?;
                    row.api_ns=row.api_ns.saturating_add(delta(t,wall()));
                    // Even a completed but unharvested batch occupies the lane.
                    let until=Instant::now()+Duration::from_secs(2);
                    loop{match pool.try_configure_idle(1,1){
                        Err(Error::Full)=>{report.blocked_reconfig+=1;break;}
                        Err(Error::Busy) if Instant::now()<until=>thread::yield_now(),
                        _=>return Err(-2),
                    }}
                    retry_control(||pool.wait_ready_background(h,Duration::from_millis(10)))?;
                    let t=wall();retry_control(||pool.try_take(rt,h,&mut output[..count]))?;
                    row.api_ns=row.api_ns.saturating_add(delta(t,wall()));
                }
                Choice::Dispatch{..}=>return Err(-2),
            }
            let elapsed=delta(start,wall());if elapsed==u64::MAX{return Err(-2);}
            row.elapsed_ns+=elapsed;
            let peak=PEAK_JOBS.load(Ordering::Relaxed) as u32;
            row.peak=row.peak.max(peak);
            if peak==0||peak>if choice==1{1}else{workers as u32}||ACTIVE_JOBS.load(Ordering::Acquire)!=0{return Err(-2);}
            // Independent serial reference, outside the recorded execution span.
            for (job,inp) in output[..count].iter().zip(&input[..count]){
                let Some(reference)=compute(inp.seed,inp.iterations,cancelled)else{return Err(-1);};
                if job.status!=0||job.value!=reference{return Err(-2);}
                row.digest=fold(row.digest,job.value);
            }
            row.completed+=1;
        }
    }
    if report.transitions!=80||report.blocked_reconfig!=80||report.cases.iter().any(|c|c.completed!=16){return Err(-2);}
    report.passed=1;Ok(())
}
#[no_mangle]
pub extern "C" fn platinum_bench_adaptive()->AdaptiveReport{
    let mut out=AdaptiveReport::default();
    let Ok(mut rt)=Runtime::new()else{out.status=-2;return out;};
    if rt.transition(Event::Ready).is_err()||rt.transition(Event::BecomeActive).is_err(){out.status=-2;return out;}
    let Ok(mut pool)=Pool::configured(4,64,64,observed_job,1,false)else{out.status=-2;return out;};
    out.status=adaptive_execute(&mut pool,&rt,&mut out).err().unwrap_or(0);
    let _=rt.transition(Event::Stop);
    let until=Instant::now()+Duration::from_secs(3);
    loop{match pool.try_shutdown(){Ok(())=>break,Err(Error::Busy) if Instant::now()<until=>thread::sleep(Duration::from_millis(1)),_=>{out.status=-4;return out;}}}
    loop{match pool.try_join(){Ok(())=>break,Err(Error::Busy|Error::Pending) if Instant::now()<until=>thread::sleep(Duration::from_millis(1)),_=>{out.status=-4;return out;}}}
    out
}
