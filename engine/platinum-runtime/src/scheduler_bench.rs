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
    let mut s=BenchStats::default();
    if !(1..=4).contains(&workers)||count==0||count as usize>MAX_JOBS||iterations==0||iterations>MAX_ITERATIONS||batches==0||batches>8192{
        s.status=-2;return s;
    }
    if cancelled(){s.status=-1;return s;}
    let Ok(mut runtime)=Runtime::new()else{s.status=-2;return s;};
    if runtime.transition(Event::Ready).is_err()||runtime.transition(Event::BecomeActive).is_err(){s.status=-2;return s;}
    let Ok(mut pool)=Pool::new(workers as usize,count as usize,1,run_job)else{s.status=-2;return s;};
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
