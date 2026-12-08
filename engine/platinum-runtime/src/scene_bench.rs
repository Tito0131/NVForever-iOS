//! Stage 1.5 D: deterministic matched CPU scene measurements, no gameplay assets.
use super::runtime::{Runtime,Event,memory::{Budget,Class,Limits,CLASS_COUNT,typed::Scratch},scene::{self,Extractor,Record,Header,VisualId,IdentityKind,Space,Cell,VisualKind,Presence,Affine,Bounds,AssetKey,Camera,index::{SceneIndex,Change},consumer::{Consumer,AssetRole,Error as CError},jobs::{SceneJob,Range}},scheduler::{Pool,Lane,Context,JobError,Error as SError}};
use std::{hint::black_box,sync::atomic::{AtomicBool,Ordering},thread,time::{Duration,Instant}};
extern "C" {
    fn platinum_bench_wall_ns()->u64;
    fn platinum_bench_cancelled()->i32;
    fn platinum_bench_thermal_guard()->i32;
    fn platinum_memory_pressure()->u32;
    fn platinum_memory_footprint()->u64;
}
const ROWS:usize=36;
const FRAMES:usize=16;
#[repr(C)]
#[derive(Clone,Copy,Default)]
pub struct Row{
    pub elements:u32,pub kind:u32,pub trial:u32,pub frames:u32,
    pub digest:u64,pub ledger:u64,pub footprint:u64,
    pub source:[u64;FRAMES],pub full:[u64;FRAMES],pub delta:[u64;FRAMES],
}
#[repr(C)]
pub struct Report{
    pub status:i32,pub passed:u32,pub row_count:u32,pub pressure:u32,
    pub ledger_peak:u64,pub ledger_final:u64,pub footprint_peak:u64,
    pub worker_batches:u64,pub worker_max_ns:u64,pub worker_records:u64,
    pub rows:[Row;ROWS],
}
impl Default for Report{fn default()->Self{Self{status:0,passed:0,row_count:0,pressure:0,ledger_peak:0,ledger_final:0,footprint_peak:0,worker_batches:0,worker_max_ns:0,worker_records:0,rows:[Row::default();ROWS]}}}
fn wall()->u64{unsafe{platinum_bench_wall_ns()}}
fn elapsed(a:u64)->Result<u64,i32>{let b=wall();if a==u64::MAX||b==u64::MAX||b<a{Err(-2)}else{Ok(b-a)}}
fn guard(deadline:Instant)->Result<(),i32>{
    if unsafe{platinum_memory_pressure()}!=0{return Err(-6);}
    if unsafe{platinum_bench_cancelled()}!=0{return Err(-1);}
    if unsafe{platinum_bench_thermal_guard()}!=0{return Err(-5);}
    if Instant::now()>=deadline{return Err(-3);}Ok(())
}
fn m<T,E>(r:Result<T,E>)->Result<T,i32>{r.map_err(|_|-2)}
fn footprint(out:&mut Report)->u64{let v=unsafe{platinum_memory_footprint()};if v!=u64::MAX{out.footprint_peak=out.footprint_peak.max(v);}v}
fn header(rev:u64)->Header{Header{simulation_revision:rev,space:Space::Exterior{worldspace:1},camera:Camera{position:[rev as f32,0.0,0.0],forward:[0.0,1.0,0.0],up:[0.0,0.0,1.0],vertical_fov_rad:1.0,aspect:2.0,near:1.0,far:10000.0}}}
fn record(id:u32)->Record{let x=(id%997) as f32;
    Record{id:VisualId{kind:IdentityKind::Placed,reference:id,incarnation:0,part:0},cell:Cell::Exterior{x:0,y:0},kind:VisualKind::Static,
    presence:Presence{gameplay_resident:true,logical_visible:true,draw_only:false,prepared:true,drawable:true,pick_proxy:true},
    transform:Affine{rows:[[1.0,0.0,0.0,x],[0.0,1.0,0.0,0.0],[0.0,0.0,1.0,0.0]]},bounds:Bounds{min:[x-1.0,-1.0,-1.0],max:[x+1.0,1.0,1.0]},
    mesh:Some(AssetKey{key:u64::from(id%127)+1,revision:1}),material:None,pose_revision:0}
}
fn active()->Result<Runtime,i32>{let mut r=m(Runtime::new())?;m(r.transition(Event::Ready))?;m(r.transition(Event::BecomeActive))?;Ok(r)}
fn mix(d:u64,v:u64)->u64{let x=d.wrapping_add(v).wrapping_add(0x9e3779b97f4a7c15);let x=(x^(x>>30)).wrapping_mul(0xbf58476d1ce4e5b9);let x=(x^(x>>27)).wrapping_mul(0x94d049bb133111eb);x^(x>>31)}
fn digest(rows:&[Record])->u64{rows.iter().fold(0,|d,r|mix(mix(d,u64::from(r.id.reference)),r.pose_revision))}
fn benchmarks(b:&Budget,deadline:Instant,out:&mut Report)->Result<(),i32>{
    let rt=active()?;
    for n in [1024usize,8192,32768]{
        let mut seed=m(Scratch::new(b,Class::Persistent,n,record(1)))?;
        for(i,r)in seed.write().iter_mut().enumerate(){*r=record(i as u32+1);}
        let mut src=m(SceneIndex::new(b,n,32,2))?;
        let mut extractor=m(Extractor::new(b,2,n))?;
        let mut full=m(Consumer::new(b,n,32))?;
        let mut delta=m(Consumer::new(b,n,32))?;
        let stable=b.snapshot().current;
        let mut rev=0u64;
        for trial in 0..4u32{for offset in 0..3u32{
            let kind=(trial+offset)%3;
            guard(deadline)?;
            rev+=1;m(src.seed(&rt,header(rev),seed.read()))?;
            let baseline=m(src.baseline(&rt,&mut extractor))?;
            m(full.accept_baseline(&rt,&baseline))?;m(delta.accept_baseline(&rt,&baseline))?;drop(baseline);
            let mut row=Row{elements:n as u32,kind,trial,ledger:stable as u64,..Row::default()};
            for frame in 0..FRAMES{
                guard(deadline)?;rev+=1;let h=header(rev);
                let mut changes=[Change::Remove(record(1).id);32];
                let count=match kind{
                    0=>0,
                    1=>{for (j,ch) in changes.iter_mut().enumerate(){let mut r=src.records()[j*n/32];r.pose_revision=frame as u64+1;*ch=Change::Upsert(r);}32},
                    _=>{changes[0]=Change::Remove(src.records()[0].id);changes[1]=Change::Upsert(record(n as u32+frame as u32+1));2}
                };
                let start=wall();let change=m(src.apply(&rt,h,black_box(&changes[..count])))?;row.source[frame]=elapsed(start)?;
                // Alternate presentation order to reduce cache/order bias.
                if (trial as usize+frame)%2==0{
                    let t=wall();let snapshot=m(src.baseline(&rt,&mut extractor))?;m(full.accept_baseline(&rt,&snapshot))?;drop(snapshot);row.full[frame]=elapsed(t)?;
                    let t=wall();m(delta.accept_delta(&rt,&change))?;row.delta[frame]=elapsed(t)?;
                }else{
                    let t=wall();m(delta.accept_delta(&rt,&change))?;row.delta[frame]=elapsed(t)?;
                    let t=wall();let snapshot=m(src.baseline(&rt,&mut extractor))?;m(full.accept_baseline(&rt,&snapshot))?;drop(snapshot);row.full[frame]=elapsed(t)?;
                }
                drop(change);
                let a=m(full.records(&rt))?;let z=m(delta.records(&rt))?;
                if black_box(a)!=black_box(z)||a!=src.records()||a.len()!=n||m(full.header(&rt))?!=h||m(delta.header(&rt))?!=h||m(full.revision(&rt))?!=m(delta.revision(&rt))?{return Err(-2);}
                let first=if kind==2{frame as u32+2}else{1};
                let last=if kind==2{n as u32+frame as u32+1}else{n as u32};
                if a[0].id.reference!=first||a[n-1].id.reference!=last{return Err(-2);}
                if kind==1{for j in 0..32{if a[j*n/32].pose_revision!=frame as u64+1{return Err(-2);}}}
                if b.snapshot().current!=stable{return Err(-2);}
                row.digest=mix(row.digest,digest(a));row.frames+=1;
            }
            row.footprint=footprint(out);
            *out.rows.get_mut(out.row_count as usize).ok_or(-2)?=row;out.row_count+=1;
        }}
    }
    out.passed|=1;Ok(())
}
fn retry<T>(deadline:Instant,mut f:impl FnMut()->Result<T,SError>)->Result<T,i32>{
    loop{guard(deadline)?;match f(){Ok(v)=>return Ok(v),Err(SError::Busy|SError::Pending)=>thread::yield_now(),_=>return Err(-2)}}
}
fn workers(b:&Budget,deadline:Instant,out:&mut Report)->Result<(),i32>{
    let mut rt=active()?;let n=8192usize;
    let mut x=m(Extractor::new(b,2,n))?;
    let mut p=m(Pool::configured_with_context_workers(4,32,32,4,false,|_|Ok(|job:SceneJob,flag:&AtomicBool,ctx:Option<&Context>|{
        if flag.load(Ordering::Acquire){return Err(JobError::Cancelled);}
        Ok(job.records(ctx)?.iter().map(|r|u64::from(r.id.reference)).sum::<u64>())
    })))?;
    let ranges:[Range;32]=std::array::from_fn(|i|Range{start:i as u32*256,count:256});
    let work=(||->Result<(),i32>{
        for round in 0..64u64{
            guard(deadline)?;
            let a=m(x.extract(&rt,header(round),n,(1..=n as u32).map(record)))?;
            let start=wall();let handle=retry(deadline,||a.submit_ranges(&mut p,&rt,Lane::Frame,&ranges))?;drop(a);
            retry(deadline,||p.wait_ready_background(handle,Duration::from_millis(10)))?;
            let mut values=[0u64;32];retry(deadline,||p.try_take(&rt,handle,&mut values))?;
            out.worker_max_ns=out.worker_max_ns.max(elapsed(start)?);
            for(i,&v)in values.iter().enumerate(){let first=i as u64*256+1;if v!=256*(2*first+255)/2{return Err(-2);}}
            out.worker_batches+=1;out.worker_records+=n as u64;
        }
        let a=m(x.extract(&rt,header(65),1,[record(1)]))?;
        if a.submit_ranges(&mut p,&rt,Lane::Frame,&[Range{start:0,count:2}])!=Err(SError::InvalidConfig){return Err(-2);}
        let h=retry(deadline,||a.submit_ranges(&mut p,&rt,Lane::Frame,&[Range{start:0,count:1}]))?;
        let tx=m(rt.begin_world_transition())?;m(rt.finish_world_transition(&tx))?;
        if a.submit_ranges(&mut p,&rt,Lane::Streaming,&[Range{start:0,count:1}])!=Err(SError::Stale){return Err(-2);}
        let mut values=[99];loop{guard(deadline)?;match p.try_take(&rt,h,&mut values){Err(SError::Busy)=>thread::yield_now(),Err(SError::Stale)=>break,_=>return Err(-2)}}
        if values!=[99]{return Err(-2);}Ok(())
    })();
    let cleanup=Instant::now()+Duration::from_secs(3);
    loop{match p.try_shutdown(){Ok(())=>break,Err(SError::Busy) if Instant::now()<cleanup=>thread::yield_now(),_=>return Err(-4)}}
    loop{match p.try_join(){Ok(())=>break,Err(SError::Busy|SError::Pending) if Instant::now()<cleanup=>thread::yield_now(),_=>return Err(-4)}}
    drop(p);work?;if x.available()!=2{return Err(-2);}out.passed|=2;Ok(())
}
fn reliability(b:&Budget,out:&mut Report)->Result<(),i32>{
    let mut rt=active()?;let mut src=m(SceneIndex::new(b,8,4,2))?;let mut x=m(Extractor::new(b,2,8))?;let mut dst=m(Consumer::new(b,8,4))?;
    let r=record(1);m(src.seed(&rt,header(1),&[r]))?;m(dst.accept_baseline(&rt,&m(src.baseline(&rt,&mut x))?))?;
    let q=m(dst.request(&rt,r.id,AssetRole::Mesh))?;
    let mut changed=r;changed.mesh=Some(AssetKey{key:q.key().key,revision:2});
    let d=m(src.apply(&rt,header(2),&[Change::Upsert(changed)]))?;m(dst.accept_delta(&rt,&d))?;drop(d);
    if dst.accept_resource(&rt,q,q.key())!=Err(CError::Stale){return Err(-2);}
    let q=m(dst.request(&rt,r.id,AssetRole::Mesh))?;
    if m(dst.accept_resource(&rt,q,q.key()))?.key!=q.key(){return Err(-2);}
    let a=m(src.apply(&rt,header(3),&[]))?;let c=m(src.apply(&rt,header(4),&[]))?;
    if src.apply(&rt,header(5),&[]).is_ok(){return Err(-2);}
    if dst.accept_delta(&rt,&c)!=Err(CError::Gap)||dst.records(&rt)!=Err(CError::Gap){return Err(-2);}
    drop(a);drop(c);m(dst.accept_baseline(&rt,&m(src.baseline(&rt,&mut x))?))?;
    let tx=m(rt.begin_world_transition())?;m(rt.finish_world_transition(&tx))?;
    if dst.accept_resource(&rt,q,q.key())!=Err(CError::Stale){return Err(-2);}
    let bnd=m(scene::spatial::transform_bounds(Affine::IDENTITY,r.bounds))?;
    if (0..3).any(|i|bnd.min[i]>r.bounds.min[i]||bnd.max[i]<r.bounds.max[i]){return Err(-2);}
    out.passed|=4;Ok(())
}
fn run(b:&Budget,out:&mut Report)->Result<(),i32>{
    let deadline=Instant::now()+Duration::from_secs(45);
    guard(deadline)?;benchmarks(b,deadline,out)?;workers(b,deadline,out)?;reliability(b,out)?;guard(deadline)?;
    if out.row_count!=ROWS as u32||out.worker_batches!=64||out.worker_records!=524288||b.snapshot().current!=0{return Err(-2);}
    for row in &out.rows{if row.frames!=FRAMES as u32{return Err(-2);}}
    out.passed|=8;Ok(())
}
#[no_mangle]
pub extern "C" fn platinum_scene_bench()->Report{
    let mut out=Report::default();
    let Ok(b)=Budget::new(Limits{total:64*1024*1024,classes:[48*1024*1024;CLASS_COUNT]})else{out.status=-2;return out;};
    footprint(&mut out);
    out.status=std::panic::catch_unwind(std::panic::AssertUnwindSafe(||run(&b,&mut out))).unwrap_or(Err(-2)).err().unwrap_or(0);
    let s=b.snapshot();out.ledger_peak=s.peak as u64;out.ledger_final=s.current as u64;out.pressure=unsafe{platinum_memory_pressure()};footprint(&mut out);out
}
