//! Main-thread-only C ABI for isolated UIKit runtime and timing probe.
#[path = "lib.rs"] pub mod runtime;
#[cfg(target_os = "ios")]
#[path = "scheduler_bench.rs"] mod scheduler_bench;
#[cfg(target_os = "ios")]
#[path = "memory_bench.rs"] mod memory_bench;
#[cfg(target_os = "ios")]
#[path = "scene_bench.rs"] mod scene_bench;
use runtime::{AppState, LifecycleAdapter, Phase};
use runtime::timing::{Clock, Cadence, Mode, SampleKind};
use std::cell::RefCell;
struct Owner {
    lifecycle: LifecycleAdapter,
    clock: Clock,
    cadence: Cadence,
}
thread_local! { static OWNER: RefCell<Option<Owner>> = const { RefCell::new(None) }; }
#[cfg(target_os = "ios")]
extern "C" { fn pthread_main_np() -> std::ffi::c_int; }
fn on_main() -> bool {
    #[cfg(target_os = "ios")]
    { unsafe { pthread_main_np() == 1 } }
    #[cfg(not(target_os = "ios"))]
    { false }
}
fn with_owner(f: impl FnOnce(&mut Option<Owner>) -> i32) -> i32 {
    if !on_main() { return -1; }
    OWNER.try_with(|o| o.try_borrow_mut().map(|mut x| f(&mut x)).unwrap_or(-2)).unwrap_or(-2)
}
fn state(n: i32) -> Option<AppState> {
    match n { 0=>Some(AppState::Active),1=>Some(AppState::Inactive),2=>Some(AppState::Background),_=>None }
}
fn phase(a: &LifecycleAdapter) -> i32 {
    match a.runtime().phase() { Phase::Booting=>0, Phase::Inactive=>1, Phase::Active=>2, Phase::Background=>3, Phase::Stopped=>4 }
}
#[no_mangle]
pub extern "C" fn platinum_runtime_init(observed: i32) -> i32 {
    let Some(observed) = state(observed) else { return -3; };
    with_owner(|slot| {
        if slot.is_some() { return -4; }
        match (LifecycleAdapter::new(observed), Cadence::new(60)) {
            (Ok(lifecycle), Ok(cadence)) => {
                *slot=Some(Owner { lifecycle, clock:Clock::new(), cadence }); 0
            }
            _=>-5
        }
    })
}
#[no_mangle]
pub extern "C" fn platinum_runtime_observe(observed: i32) -> i32 {
    let Some(observed) = state(observed) else { return -3; };
    with_owner(|slot| match slot.as_mut() { Some(a)=>a.lifecycle.observe(observed).map(|_| phase(&a.lifecycle)).unwrap_or(-5),None=>-4 })
}
#[no_mangle]
pub extern "C" fn platinum_runtime_ready() -> i32 {
    with_owner(|slot| match slot.as_mut() { Some(a)=>a.lifecycle.ready().map(|_| phase(&a.lifecycle)).unwrap_or(-5),None=>-4 })
}
#[no_mangle]
pub extern "C" fn platinum_runtime_stop() -> i32 {
    with_owner(|slot| match slot.as_mut() { Some(a)=>a.lifecycle.stop().map(|_| phase(&a.lifecycle)).unwrap_or(-5),None=>-4 })
}
#[no_mangle]
pub extern "C" fn platinum_runtime_release() -> i32 {
    with_owner(|slot| match slot.as_ref() {
        Some(a) if a.lifecycle.runtime().phase() == Phase::Stopped => { *slot = None; 0 },
        Some(_) => -6,
        None => -4,
    })
}

/// By-value C ABI: no pointer ownership, shared buffers or borrowed references.
/// Cadence is synthetic 60Hz work permission only, never a real gameplay tick.
#[repr(C)]
#[derive(Default)]
pub struct TimingReading {
    pub status: i32,
    pub kind: u32,
    pub granted: u32,
    pub reserved: u32,
    pub wall_ns: u64,
    pub active_ns: u64,
    pub world_ns: u64,
    pub pending_credit: u64,
}
#[no_mangle]
pub extern "C" fn platinum_timing_sample(now_ns: u64, mode: u32) -> TimingReading {
    let mut out = TimingReading::default();
    let mode = match mode { 0=>Mode::World,1=>Mode::Menu,_=>{out.status=-3;return out;} };
    out.status = with_owner(|slot| {
        let Some(owner) = slot.as_mut() else { return -4; };
        let Ok(sample) = owner.clock.sample(now_ns, owner.lifecycle.runtime(), mode) else {
            return -7;
        };
        if sample.kind == SampleKind::World {
            let Ok(grants) = owner.cadence.offer(sample.world_candidate_ns(), 4) else {
                return -8;
            };
            out.granted = grants.granted;
        }
        out.kind = match sample.kind {
            SampleKind::First=>0, SampleKind::Rebase=>1, SampleKind::Blocked=>2,
            SampleKind::World=>3, SampleKind::Menu=>4,
        };
        out.wall_ns=sample.wall_ns;
        out.active_ns=sample.active_ns();
        out.world_ns=sample.world_candidate_ns();
        out.pending_credit=owner.cadence.pending_credit();
        0
    });
    out
}

// Phase3 standalone native asset backend fixture. By-value ABI, no raw pointer
// ownership across language boundary. Uses the same checked packers as game capture.
#[repr(C)]
pub struct WorldFixture {
    pub status:i32,pub mesh_bytes:u32,pub texture_bytes:u32,pub index_offset:u32,
    pub mesh:[u8;198],pub texture:[u8;84],
}
#[no_mangle]
pub extern "C" fn platinum_world_fixture()->WorldFixture{
    use runtime::{memory::{Budget,Limits,CLASS_COUNT},scene::AssetKey,world_asset::{self,StaticTriangles},world_texture::{self,Descriptor,Format,Role}};
    let mut out=WorldFixture{status:-1,mesh_bytes:0,texture_bytes:0,index_offset:0,mesh:[0;198],texture:[0;84]};
    if !on_main(){return out;}
    let Ok(b)=Budget::new(Limits{total:4096,classes:[4096;CLASS_COUNT]})else{return out;};
    let k=AssetKey{key:1,revision:1};
    let p=[[-1.,-1.,0.5],[3.,-1.,0.5],[-1.,3.,0.5]];
    let n=[[0.,0.,1.];3];let t=[[1.,0.,0.,1.];3];let uv=[[0.,0.],[2.,0.],[0.,2.]];let c=[[1.;4];3];
    let input=StaticTriangles{positions:&p,normals:&n,tangents:&t,uv0:&uv,colors:&c,indices:&[0,1,2]};
    let Ok(mesh)=world_asset::prepare(&b,k,&input,4096)else{return out;};
    let mut tex=[0u8;84];
    for p in tex[..64].chunks_exact_mut(4){p.copy_from_slice(&[16,32,48,255]);}
    for p in tex[64..80].chunks_exact_mut(4){p.copy_from_slice(&[80,96,112,255]);}
    tex[80..].copy_from_slice(&[64,128,192,64]);
    let desc=Descriptor{key:AssetKey{key:2,revision:1},width:4,height:4,mip_count:3,format:Format::Rgba8,role:Role::Linear};
    let Ok(texture)=world_texture::prepare(&b,desc,&tex,4096,|f|f==Format::Rgba8)else{return out;};
    if mesh.bytes().len()!=out.mesh.len()||texture.bytes().len()!=out.texture.len()||mesh.layout().index_format!=world_asset::IndexFormat::U16{return out;}
    out.mesh.copy_from_slice(mesh.bytes());out.texture.copy_from_slice(texture.bytes());
    out.mesh_bytes=out.mesh.len() as u32;out.texture_bytes=out.texture.len() as u32;
    out.index_offset=mesh.layout().index_offset as u32;out.status=0;out
}

// Pure by-value fixture; no owner access or pointer crossing. Worker-safe.
#[no_mangle]
pub extern "C" fn platinum_graphics_fixture()->runtime::graphics_fixture::GraphicsFixture{runtime::graphics_fixture::fixture()}

#[no_mangle]
pub extern "C" fn platinum_particle_raster_fixture()->runtime::particle_raster_reference::RasterFixture{runtime::particle_raster_reference::fixture()}

#[no_mangle]
pub extern "C" fn platinum_skin_raster_fixture()->runtime::skin_raster_reference::SkinRasterFixture{runtime::skin_raster_reference::fixture()}

#[no_mangle]
pub extern "C" fn platinum_detail_raster_fixture()->runtime::detail_raster_reference::DetailRasterFixture{runtime::detail_raster_reference::fixture()}

#[no_mangle]
pub extern "C" fn platinum_surface_detail_fixture()->runtime::surface_detail_reference::Fixture{runtime::surface_detail_reference::fixture()}

#[no_mangle]
pub extern "C" fn platinum_lit_raster_fixture()->runtime::lit_raster_reference::LitRasterFixture{runtime::lit_raster_reference::fixture()}

#[no_mangle]
pub extern "C" fn platinum_material_raster_fixture()->runtime::material_raster_reference::MaterialRasterFixture{runtime::material_raster_reference::fixture()}

#[no_mangle]
pub extern "C" fn platinum_rigid_raster_fixture()->runtime::rigid_raster_reference::RigidRasterFixture{runtime::rigid_raster_reference::fixture()}

#[no_mangle]
pub extern "C" fn platinum_light_raster_fixture()->runtime::light_raster_reference::LightRasterFixture{runtime::light_raster_reference::fixture()}

#[no_mangle]
pub extern "C" fn platinum_water_raster_fixture()->runtime::water_raster_reference::WaterRasterFixture{runtime::water_raster_reference::fixture()}

#[no_mangle]
pub extern "C" fn platinum_post_raster_fixture()->runtime::post_raster_reference::PostRasterFixture{runtime::post_raster_reference::fixture()}

#[no_mangle]
pub extern "C" fn platinum_unified_frame_fixture()->runtime::unified_frame_reference::UnifiedFixture{runtime::unified_frame_reference::fixture()}

#[no_mangle]
pub extern "C" fn platinum_unified_hdr_fixture()->runtime::unified_frame_reference::UnifiedFixture{runtime::unified_frame_reference::hdr_fixture()}

// Main-thread native attachment ownership exercise. The retained native bundle
// is released by its Drop callback before the slot's reservation is released.
// No GPU callback enters Rust directly; owner retirement runs on main.
mod graphics_owner_ffi {
    use super::{on_main,runtime};
    use runtime::{Runtime,Event,graphics_target_reference::{TargetSlot,Token,Error},graphics_frame_reference::{Request,Size,ColorMode,Shadows},memory::{Budget,Limits,CLASS_COUNT,Pressure}};
    use std::{cell::RefCell,ffi::c_void,sync::atomic::{AtomicU64,Ordering}};
    type Alloc=extern "C" fn(*mut c_void,u32,usize,*mut usize)->*mut c_void;
    type Release=extern "C" fn(*mut c_void);
    struct Native{ptr:*mut c_void,release:Release}
    impl Drop for Native{fn drop(&mut self){(self.release)(self.ptr);}}
    struct Owner{runtime:Runtime,budget:Budget,slot:TargetSlot<Native>,flight:Option<(u64,Token)>}
    static NEXT:AtomicU64=AtomicU64::new(1);
    fn serial()->Option<u64>{NEXT.fetch_update(Ordering::Relaxed,Ordering::Relaxed,|x|x.checked_add(1)).ok()}
    thread_local!{static G:RefCell<Option<Owner>>=const{RefCell::new(None)};}
    const CAP:usize=6*1024*1024;
    fn with(f:impl FnOnce(&mut Option<Owner>)->i32)->i32{
        if !on_main(){return -1;}
        G.try_with(|g|g.try_borrow_mut().map(|mut v|f(&mut v)).unwrap_or(-2)).unwrap_or(-2)
    }
    #[repr(C)]
    pub struct Lease{pub status:i32,pub reserved:u32,pub serial:u64,pub resource:*mut c_void,pub charged:usize,pub actual:usize}
    #[no_mangle]
    pub extern "C" fn platinum_graphics_owner_init()->i32{
        with(|v|{
            if v.is_some(){return -3;}
            let Some(id)=serial()else{return -4;};
            let Ok(mut r)=Runtime::new()else{return -4;};
            if r.transition(Event::Ready).is_err()||r.transition(Event::BecomeActive).is_err(){return -4;}
            let Ok(b)=Budget::new(Limits{total:CAP,classes:[CAP;CLASS_COUNT]})else{return -4;};
            let Ok(slot)=TargetSlot::new(id,&b)else{return -4;};
            *v=Some(Owner{runtime:r,budget:b,slot,flight:None});0
        })
    }
    #[no_mangle]
    pub extern "C" fn platinum_graphics_owner_acquire(mode:u32,ceiling:usize,ctx:*mut c_void,alloc:Alloc,release:Release)->Lease{
        let mut out=Lease{status:-1,reserved:0,serial:0,resource:std::ptr::null_mut(),charged:0,actual:0};
        out.status=with(|v|{
            let Some(o)=v.as_mut()else{return -3;};
            if o.flight.is_some(){return -5;}
            if mode>1||ceiling>CAP{return -6;}
            let Some(id)=serial()else{return -4;};let Some(ticket)=o.runtime.admit_work()else{return -7;};
            let size=Size{width:32,height:32};
            let request=Request{size,color:if mode==0{ColorMode::LdrLinear}else{ColorMode::HdrLinear},shadows:Shadows::Refresh,water:true,mirror:Some(size),transparent:true,post:true};
            let t=o.slot.begin(&o.runtime,ticket,request,ceiling,|_|{
                let mut actual=0;let ptr=alloc(ctx,mode,ceiling,&mut actual);
                if ptr.is_null(){return Err(Error::Allocation);}
                Ok((Native{ptr,release},actual))
            });
            let Ok(t)=t else{return -8;};
            let Some(resource)=o.slot.encoding(&o.runtime,t)else{let _=o.slot.finish(&o.runtime,t,false);return -9;};
            out.resource=resource.ptr;out.serial=id;out.charged=o.budget.snapshot().current;out.actual=o.slot.actual_bytes();
            o.flight=Some((id,t));0
        });
        out
    }
    #[no_mangle]
    pub extern "C" fn platinum_graphics_owner_finish(id:u64,ok:u32)->i32{
        with(|v|{
            let Some(o)=v.as_mut()else{return -3;};
            let Some((serial,t))=o.flight else{return -5;};
            if id!=serial||ok>1{return -6;}
            match o.slot.finish(&o.runtime,t,ok!=0){Ok(accepted)=>{o.flight=None;i32::from(accepted)},Err(_)=>-8}
        })
    }
    #[no_mangle]
    pub extern "C" fn platinum_graphics_owner_pressure(critical:u32)->i32{
        with(|v|{
            let Some(o)=v.as_mut()else{return -3;};
            if critical>1{return -6;}
            o.budget.set_pressure(if critical==1{Pressure::Critical}else{Pressure::Normal});
            if critical==1{o.slot.trim();}0
        })
    }
    #[no_mangle]
    pub extern "C" fn platinum_graphics_owner_charged()->usize{
        let mut bytes=usize::MAX;
        let _=with(|v|{if let Some(o)=v.as_ref(){bytes=o.budget.snapshot().current;0}else{-3}});
        bytes
    }
    #[no_mangle]
    pub extern "C" fn platinum_graphics_owner_release()->i32{
        with(|v|{
            let Some(o)=v.as_mut()else{return -3;};
            if o.flight.is_some()||o.slot.busy(){return -5;}
            o.slot.trim();if o.budget.snapshot().current!=0{return -8;}
            *v=None;0
        })
    }
}
