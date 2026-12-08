//! Bounded native CPU memory fixture. No forced OS pressure or gameplay assets.
use super::runtime::{Runtime,Event};
use super::runtime::memory::{Budget,Limits,Class,Pressure,Error,CLASS_COUNT,BlockArena,typed::{Buffer,ReadLease,Positions,Scratch},frame::{FrameRing,FrameScratch},cache::{Cache,Reclaimer}};
use super::runtime::scheduler::{Pool,Lane,Error as SError,JobError,Context};
use std::{hint::black_box,sync::atomic::{AtomicBool,Ordering},thread,time::{Duration,Instant}};
extern "C"{
    fn platinum_bench_wall_ns()->u64;
    fn platinum_bench_process_cpu_ns()->u64;
    fn platinum_bench_cancelled()->i32;
    fn platinum_bench_thermal_guard()->i32;
    fn platinum_memory_pressure()->u32;
    fn platinum_memory_footprint()->u64;
}
const ROWS:usize=72;
const CYCLES:usize=24;
#[repr(C)]
#[derive(Clone,Copy,Default)]
pub struct Row{
    pub kind:u32,pub trial:u32,pub elements:u32,pub iterations:u32,
    pub elapsed_ns:u64,pub cpu_ns:u64,pub digest:u64,pub explicit_allocs:u64,pub copied_bytes:u64,pub footprint:u64,
}
#[repr(C)]
pub struct Report{
    pub status:i32,pub passed:u32,pub row_count:u32,pub pressure:u32,
    pub ledger_peak:u64,pub ledger_final:u64,pub footprint_peak:u64,pub frame_max_ns:u64,
    pub reclaim_ns:u64,pub ring_batches:u64,pub retired:u64,pub held_bytes:u64,
    pub rows:[Row;ROWS],
    pub cycles_completed:u64,pub cycle_footprint:[u64;CYCLES],pub cycle_ledger:[u64;CYCLES],
}
impl Default for Report{
    fn default()->Self{Self{status:0,passed:0,row_count:0,pressure:0,ledger_peak:0,ledger_final:0,footprint_peak:0,frame_max_ns:0,reclaim_ns:0,ring_batches:0,retired:0,held_bytes:0,rows:[Row::default();ROWS],cycles_completed:0,cycle_footprint:[0;CYCLES],cycle_ledger:[0;CYCLES]}}
}
fn wall()->u64{unsafe{platinum_bench_wall_ns()}}
fn cpu()->u64{unsafe{platinum_bench_process_cpu_ns()}}
fn elapsed(a:u64,b:u64)->Result<u64,i32>{if a==u64::MAX||b==u64::MAX||b<a{Err(-2)}else{Ok(b-a)}}
fn sample(out:&mut Report)->u64{
    let n=unsafe{platinum_memory_footprint()};
    if n!=u64::MAX{out.footprint_peak=out.footprint_peak.max(n);}
    n
}
fn guard(b:&Budget,deadline:Instant)->Result<(),i32>{
    let pressure=unsafe{platinum_memory_pressure()};
    if pressure!=0{b.set_pressure(if pressure>=2{Pressure::Critical}else{Pressure::Warning});return Err(-6);}
    if unsafe{platinum_bench_cancelled()}!=0{return Err(-1);}
    if unsafe{platinum_bench_thermal_guard()}!=0{return Err(-5);}
    if Instant::now()>=deadline{return Err(-3);}
    Ok(())
}
fn m<T>(v:Result<T,Error>)->Result<T,i32>{v.map_err(|_|-2)}
fn retry<T>(b:&Budget,deadline:Instant,mut f:impl FnMut()->Result<T,SError>)->Result<T,i32>{
    loop{guard(b,deadline)?;match f(){Ok(v)=>return Ok(v),Err(SError::Busy|SError::Pending|SError::Full)=>thread::yield_now(),_=>return Err(-2)}}
}
fn row(out:&mut Report,kind:u32,trial:u32,elements:usize,iterations:u32,start:u64,c0:u64,digest:u64,alloc:u64,copies:u64)->Result<(),i32>{
    let dt=elapsed(start,wall())?;let dc=elapsed(c0,cpu())?;let footprint=sample(out);
    let slot=out.rows.get_mut(out.row_count as usize).ok_or(-2)?;
    *slot=Row{kind,trial,elements:elements as u32,iterations,elapsed_ns:dt,cpu_ns:dc,digest,explicit_allocs:alloc,copied_bytes:copies,footprint};
    out.row_count+=1;Ok(())
}
// Nonlinear rolling accumulator; repeated identical values no longer XOR away.
fn mix(d:u64,v:u64)->u64{let x=d.wrapping_add(v).wrapping_add(0x9e3779b97f4a7c15);let x=(x^(x>>30)).wrapping_mul(0xbf58476d1ce4e5b9);let x=(x^(x>>27)).wrapping_mul(0x94d049bb133111eb);x^(x>>31)}
#[repr(C)]
#[derive(Clone,Copy)]
struct Point{x:f32,y:f32,z:f32}
fn layout(b:&Budget,deadline:Instant,out:&mut Report)->Result<(),i32>{
    for n in [16384usize,262144]{
        let mut aos=m(Buffer::new(b,Class::Persistent,n,Point{x:0.0,y:0.0,z:0.0}))?;
        let mut soa=m(Positions::new(b,Class::Persistent,n))?;
        let c=m(soa.try_columns_mut())?;let mut ex=0u64;let mut all=0u64;
        for (i,p) in m(aos.try_write())?.iter_mut().enumerate(){
            let x=(i%997) as f32;let y=(i%127) as f32;let z=(i%31) as f32;
            *p=Point{x,y,z};c.x[i]=x;c.y[i]=y;c.z[i]=z;ex+=x as u64;all+=x as u64+y as u64+z as u64;
        }
        sample(out);
        let rounds=if n==16384{64}else{16};
        for trial in 0..4u32{for off in 0..4u32{
            let kind=(off+trial)%4;let mut digest=0;
            guard(b,deadline)?;
            let start=wall();let c0=cpu();
            for _ in 0..rounds{
                let value:u64=match kind{
                    0=>black_box(aos.read()).iter().map(|p|p.x as u64).sum(),
                    1=>black_box(soa.columns().x).iter().map(|&x|x as u64).sum(),
                    2=>black_box(aos.read()).iter().map(|p|p.x as u64+p.y as u64+p.z as u64).sum(),
                    _=>{let c=soa.columns();black_box(c.x).iter().zip(black_box(c.y)).zip(black_box(c.z)).map(|((&x,&y),&z)|x as u64+y as u64+z as u64).sum()}
                };
                if value!=if kind<2{ex}else{all}{return Err(-2);}
                digest=mix(digest,black_box(value));
            }
            row(out,kind,trial,n,rounds,start,c0,digest,0,0)?;
        }}
    }
    out.passed|=1;Ok(())
}
fn allocations(b:&Budget,deadline:Instant,out:&mut Report)->Result<(),i32>{
    for n in [1024usize,65536]{
        let rounds=if n==1024{4096}else{512};
        let mut arena=m(BlockArena::new(b,Class::Frame,1,n))?;
        for trial in 0..4u32{for off in 0..2u32{
            let kind=4+(off+trial)%2;let mut digest=0;
            guard(b,deadline)?;let start=wall();let c0=cpu();
            for i in 0..rounds{
                let value=(i%251) as u8;
                if kind==4{
                    // Fresh initialized Vec and drop, same byte writes as arena.
                    let mut v=Vec::new();v.try_reserve_exact(n).map_err(|_|-2)?;v.resize(n,0u8);
                    v[0]=value;v[n-1]=value.wrapping_add(1);
                    let v=black_box(v.as_slice());digest=mix(digest,u64::from(v[0])+u64::from(v[n-1]));
                }else{
                    let h=m(arena.acquire())?;
                    let v=m(arena.write(h))?;v[0]=value;v[n-1]=value.wrapping_add(1);
                    let v=black_box(m(arena.read(h))?);digest=mix(digest,u64::from(v[0])+u64::from(v[n-1]));
                    m(arena.release(h))?;
                }
            }
            row(out,kind,trial,n,rounds,start,c0,digest,if kind==4{u64::from(rounds)}else{0},0)?;
        }}
        if arena.stats().live!=0||arena.stats().peak_live!=1{return Err(-2);}
    }
    out.passed|=2;Ok(())
}
fn overwrite(b:&Budget,deadline:Instant,out:&mut Report)->Result<(),i32>{
    let n=65536usize;let rounds=512u32;
    let mut src=m(Scratch::new(b,Class::Frame,n,0u8))?;
    for(i,v)in src.write().iter_mut().enumerate(){*v=(i%251) as u8;}
    let mut arena=m(BlockArena::new(b,Class::Frame,1,n))?;
    for trial in 0..4u32{for off in 0..2u32{
        let kind=8+(off+trial)%2;let mut digest=0;
        guard(b,deadline)?;let start=wall();let c0=cpu();
        for i in 0..rounds{
            src.write()[0]=(i%251) as u8;
            let source=black_box(src.read());
            let h=if kind==8{let h=m(arena.acquire())?;m(arena.write(h))?.copy_from_slice(source);h}else{m(arena.acquire_copy(source))?};
            let data=black_box(m(arena.read(h))?);
            if data[0]!=source[0]||data[n-1]!=source[n-1]{return Err(-2);}
            digest=mix(digest,u64::from(data[0])+u64::from(data[n-1]));
            m(arena.release(h))?;
        }
        row(out,kind,trial,n,rounds,start,c0,digest,0,n as u64*u64::from(rounds))?;
        let h=m(arena.acquire_copy(src.read()))?;
        if m(arena.read(h))?!=src.read(){return Err(-2);}
        m(arena.release(h))?;
    }}
    out.passed|=64;Ok(())
}
fn sharing(b:&Budget,deadline:Instant,out:&mut Report)->Result<(),i32>{
    for n in [16384usize,262144]{
        let mut src=m(Buffer::new(b,Class::Persistent,n,0u32))?;
        for (i,v) in m(src.try_write())?.iter_mut().enumerate(){*v=(i%997) as u32;}
        let lease=src.lease();let expected=src.read().iter().map(|&v|u64::from(v)).sum::<u64>();
        let mut scratch=m(Scratch::new(b,Class::Frame,n,0u32))?;
        if lease.read().as_ptr()!=src.read().as_ptr()||src.try_write()!=Err(Error::Busy){return Err(-2);}
        sample(out);
        let rounds=if n==16384{128}else{32};
        for trial in 0..4u32{for off in 0..2u32{
            let kind=6+(off+trial)%2;let mut digest=0;
            guard(b,deadline)?;let start=wall();let c0=cpu();
            for _ in 0..rounds{
                let data=if kind==6{scratch.write().copy_from_slice(black_box(lease.read()));scratch.read()}else{lease.read()};
                let value=black_box(data).iter().map(|&v|u64::from(v)).sum::<u64>();
                if value!=expected{return Err(-2);}digest=mix(digest,black_box(value));
            }
            row(out,kind,trial,n,rounds,start,c0,digest,0,if kind==6{n as u64*4*u64::from(rounds)}else{0})?;
        }}
        let bytes=src.reserved_bytes();drop(src);
        if lease.reserved_bytes()!=bytes||lease.read().len()!=n{return Err(-2);}
        drop(lease);
    }
    out.passed|=4;Ok(())
}
fn rotation(b:&Budget,deadline:Instant,out:&mut Report)->Result<(),i32>{
    let mut rt=Runtime::new().map_err(|_|-2)?;rt.transition(Event::Ready).map_err(|_|-2)?;rt.transition(Event::BecomeActive).map_err(|_|-2)?;
    let mut ring=m(FrameRing::new(b,2,4096,0u64))?;
    let mut scratch=m(FrameScratch::new(b,128,0u64))?;
    if m(scratch.take(128,7))?[127]!=7||scratch.take(1,0)!=Err(Error::Full){return Err(-2);}
    scratch.reset();if m(scratch.take(1,9))?[0]!=9||scratch.peak()!=128{return Err(-2);}
    let mut pool=Pool::configured_with_context_workers(4,64,64,4,false,|_|Ok(|index:u32,flag:&AtomicBool,ctx:Option<&Context>|{
        let data=ReadLease::<u64>::read_context(ctx.ok_or(JobError::Failed)?).ok_or(JobError::Failed)?;
        let start=index as usize*64;let block=data.get(start..start+64).ok_or(JobError::Failed)?;
        if flag.load(Ordering::Acquire){return Err(JobError::Cancelled);}
        Ok(block.iter().sum::<u64>())
    })).map_err(|_|-2)?;
    let input:[u32;64]=std::array::from_fn(|i|i as u32);let mut values=[0u64;64];
    let work=(||->Result<(),i32>{
    for round in 0..64u64{
        guard(b,deadline)?;let start=wall();
        let a=m(ring.try_publish(&rt,|v|{v.fill(round+1);Ok(())}))?;
        let h=retry(b,deadline,||a.submit(&mut pool,&rt,Lane::Frame,&input))?;drop(a);
        let c=m(ring.try_publish(&rt,|v|{v.fill(round+2);Ok(())}))?;
        let j=retry(b,deadline,||c.submit(&mut pool,&rt,Lane::Streaming,&input))?;drop(c);
        if ring.available()!=0||!matches!(ring.try_publish(&rt,|_|Ok(())),Err(Error::Full)){return Err(-2);}
        retry(b,deadline,||pool.wait_ready_background(h,Duration::from_millis(10)))?;
        retry(b,deadline,||pool.try_take(&rt,h,&mut values))?;
        if values!=[64*(round+1);64]{return Err(-2);}
        retry(b,deadline,||pool.wait_ready_background(j,Duration::from_millis(10)))?;
        retry(b,deadline,||pool.try_take(&rt,j,&mut values))?;
        if values!=[64*(round+2);64]||ring.available()!=2{return Err(-2);}
        out.ring_batches+=2;out.frame_max_ns=out.frame_max_ns.max(elapsed(start,wall())?);
    }
    let a=m(ring.try_publish(&rt,|v|{v.fill(1);Ok(())}))?;
    let h=retry(b,deadline,||a.submit(&mut pool,&rt,Lane::Frame,&input))?;
    let tx=rt.begin_world_transition().map_err(|_|-2)?;rt.finish_world_transition(&tx).map_err(|_|-2)?;
    if a.submit(&mut pool,&rt,Lane::Streaming,&input)!=Err(SError::Stale){return Err(-2);}
    values.fill(99);loop{guard(b,deadline)?;match pool.try_take(&rt,h,&mut values){
        Err(SError::Busy)=>thread::yield_now(),Err(SError::Stale)=>break,_=>return Err(-2)
    }}
    if values!=[99;64]{return Err(-2);}drop(a);
    Ok(())})();
    // Cleanup must not reuse a cancelled/pressure-gated retry helper.
    let cleanup=Instant::now()+Duration::from_secs(3);
    loop{match pool.try_shutdown(){Ok(())=>break,Err(SError::Busy) if Instant::now()<cleanup=>thread::yield_now(),_=>return Err(-4)}}
    loop{match pool.try_join(){Ok(())=>break,Err(SError::Busy|SError::Pending) if Instant::now()<cleanup=>thread::yield_now(),_=>return Err(-4)}}
    drop(pool);work?;
    if ring.available()!=2{return Err(-2);}out.passed|=8;Ok(())
}
fn cache_pressure(b:&Budget,deadline:Instant,out:&mut Report)->Result<(),i32>{
    let mut cache=m(Cache::new(b,4,4*262144))?;let mut retire=m(Reclaimer::new(b,4,4*262144))?;
    for key in 1..=4u32{
        let value=m(Buffer::new(b,Class::Cache,65536,key))?.into_lease();
        cache.try_insert(key,value).map_err(|_|-2)?;
    }
    let work=(||->Result<(),i32>{
    let pin=m(cache.get(1))?.ok_or(-2)?;out.held_bytes=pin.reserved_bytes() as u64;sample(out);
    b.set_pressure(Pressure::Warning);
    // Optional request larger than warning limit, but within full configured cap.
    if !matches!(b.reserve(Class::Cache,5*1024*1024),Err(Error::Pressure)){return Err(-2);}
    b.set_pressure(Pressure::Critical);
    if !matches!(b.reserve(Class::Streaming,1),Err(Error::Pressure)){return Err(-2);}
    let start=wall();
    for expected in [2,3,4]{
        loop{guard(b,deadline)?;match cache.try_evict(&mut retire){Ok(Some(k)) if k==expected=>break,Err(Error::Busy|Error::Full)=>thread::yield_now(),_=>return Err(-2)}}
    }
    if m(cache.try_evict(&mut retire))?.is_some()||pin.read()[0]!=1||cache.bytes()!=out.held_bytes as usize{return Err(-2);}
    drop(pin);
    loop{guard(b,deadline)?;match cache.try_evict(&mut retire){Ok(Some(1))=>break,Err(Error::Busy|Error::Full)=>thread::yield_now(),_=>return Err(-2)}}
    out.reclaim_ns=elapsed(start,wall())?;Ok(())})();
    let join_start=wall();retire.close();
    let cleanup=Instant::now()+Duration::from_secs(3);
    loop{match retire.try_join(){Ok(())=>break,Err(Error::Busy) if Instant::now()<cleanup=>thread::yield_now(),_=>return Err(-4)}}
    work?;
    let stats=m(retire.try_stats())?;out.retired=stats.reclaimed;out.reclaim_ns=out.reclaim_ns.saturating_add(elapsed(join_start,wall())?);
    if stats.pending!=0||stats.bytes!=0||stats.reclaimed!=4||cache.bytes()!=0||b.snapshot().classes[Class::Cache as usize]!=0{return Err(-2);}
    b.set_pressure(Pressure::Normal);
    let v=m(b.reserve(Class::Streaming,1024))?;drop(v);out.passed|=16;Ok(())
}
fn repeated_lifetimes(b:&Budget,deadline:Instant,out:&mut Report)->Result<(),i32>{
    for cycle in 0..CYCLES{
        guard(b,deadline)?;
        {
            // Recreate matched 6 MiB resident storage, touch each page via fill,
            // retain a shared lease beyond owner lifetime, then release it.
            let mut a=m(Buffer::new(b,Class::Persistent,262144,Point{x:0.0,y:0.0,z:0.0}))?;
            let mut z=m(Positions::new(b,Class::Persistent,262144))?;
            let p=Point{x:cycle as f32+1.0,y:2.0,z:3.0};
            m(a.try_write())?.fill(p);
            let columns=m(z.try_columns_mut())?;columns.x.fill(p.x);columns.y.fill(p.y);columns.z.fill(p.z);
            let l=a.lease();let q=z.lease();drop(a);drop(z);
            if b.snapshot().current!=6291456||black_box(l.read())[262143].x!=p.x||black_box(q.columns().z)[262143]!=3.0{return Err(-2);}
            sample(out);drop(l);drop(q);
        }
        // Let deferred OS accounting settle, without forcing allocator purge.
        thread::sleep(Duration::from_millis(25));guard(b,deadline)?;
        let current=b.snapshot().current;let physical=sample(out);
        if current!=0||physical==u64::MAX{return Err(-2);}
        out.cycle_ledger[cycle]=current as u64;out.cycle_footprint[cycle]=physical;
        out.cycles_completed+=1;
    }
    out.passed|=128;Ok(())
}
fn run(b:&Budget,out:&mut Report)->Result<(),i32>{
    let deadline=Instant::now()+Duration::from_secs(30);
    guard(b,deadline)?;layout(b,deadline,out)?;allocations(b,deadline,out)?;sharing(b,deadline,out)?;overwrite(b,deadline,out)?;rotation(b,deadline,out)?;cache_pressure(b,deadline,out)?;repeated_lifetimes(b,deadline,out)?;
    guard(b,deadline)?;
    if out.row_count!=ROWS as u32||b.snapshot().current!=0{return Err(-2);}
    // Verify all paired measured digests independent of timing.
    for r in &out.rows{
        let peer=out.rows.iter().find(|v|v.kind==(r.kind^1)&&v.elements==r.elements&&v.trial==r.trial).ok_or(-2)?;
        if r.digest!=peer.digest||r.iterations!=peer.iterations{return Err(-2);}
    }
    out.passed|=32;Ok(())
}
#[no_mangle]
pub extern "C" fn platinum_memory_bench()->Report{
    let mut out=Report::default();
    let Ok(b)=Budget::new(Limits{total:32*1024*1024,classes:[16*1024*1024,8*1024*1024,8*1024*1024,8*1024*1024,8*1024*1024]})else{out.status=-2;return out;};
    sample(&mut out);
    out.status=std::panic::catch_unwind(std::panic::AssertUnwindSafe(||run(&b,&mut out))).unwrap_or(Err(-2)).err().unwrap_or(0);
    let snap=b.snapshot();out.ledger_peak=snap.peak as u64;out.ledger_final=snap.current as u64;out.pressure=unsafe{platinum_memory_pressure()};sample(&mut out);out
}
