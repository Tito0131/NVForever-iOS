//! Owner-thread direct Metal mesh uploads. The C shim copies the borrowed
//! input before returning, retains itself through real command completion.
use platinum_runtime::{Runtime,WorkTicket,gpu_residency::{self,Residency,UploadToken,FrameLease},memory::{Budget,Limits,CLASS_COUNT,Class,Reservation},scene::AssetKey};
use std::{ffi::c_void,ptr::NonNull,marker::PhantomData,rc::Rc,cell::RefCell};
use bevy::{asset::AssetId,prelude::Mesh};
const CEILING:usize=4*1024*1024;
const SLOTS:usize=3;
const MAX_PENDING:usize=2;
const STAGING_MIN:usize=64*1024;
const STAGING_MAX:usize=1024*1024;
const POOLED_PRIVATE_CEILING:usize=2*1024*1024;
use platinum_runtime::streaming::Credits;
pub(crate) const TEXTURE_DOMAIN:u64=1<<63;
#[repr(C)]
#[derive(Clone,Copy,Default)]
struct Mip{width:u32,height:u32,offset:usize,row:usize,bytes:usize}
use platinum_runtime::world_texture::{PreparedTexture,Format};
unsafe extern "C"{
    fn platinum_game_staging_allocate(capacity:usize,actual:*mut usize)->*mut c_void;
    fn platinum_game_staging_release(handle:*mut c_void);
    fn platinum_game_mesh_allocate(data:*const u8,len:usize,staging:*mut c_void,actual:*mut usize)->*mut c_void;
    fn platinum_game_texture_allocate(data:*const u8,len:usize,mips:*const Mip,count:usize,format:i32,staging:*mut c_void,actual:*mut usize)->*mut c_void;
    fn platinum_game_texture_supported(format:i32)->i32;
    fn platinum_game_upload_start(handle:*mut c_void)->i32;
    fn platinum_game_upload_status(handle:*mut c_void,gpu_us:*mut u64)->i32;
    fn os_proc_available_memory()->usize;
    fn platinum_game_upload_release(handle:*mut c_void);
    fn platinum_game_target_allocate(actual:*mut usize)->*mut c_void;
    fn platinum_game_target_release(handle:*mut c_void);
    fn platinum_game_draw(target:*mut c_void,groups:*const NativeGroup,count:usize)->*mut c_void;
    fn platinum_game_draw_gpu_only(target:*mut c_void,groups:*const NativeGroup,count:usize)->*mut c_void;
    fn platinum_game_gpu_preview_start(target:*mut c_void,draw:*mut c_void,aspect:f32)->*mut c_void;
    fn platinum_game_gpu_preview_status(handle:*mut c_void,gpu_us:*mut u64)->i32;
    fn platinum_game_gpu_preview_release(handle:*mut c_void);
    fn platinum_game_gpu_preview_current()->i32;
    fn platinum_game_gpu_preview_reveal(handle:*mut c_void)->i32;
    fn platinum_game_phase4_prepare(bytes:*const u8,len:usize,dfg:*const u8,dfg_len:usize)->i32;
    fn platinum_game_phase4_specular_ready()->i32;
    fn platinum_game_phase4_lighting_ready()->i32;
    fn platinum_game_phase4_draw(target:*mut c_void,view:*const ViewUniform,groups:*const NativePhase4Group,count:usize,lighting:*const platinum_runtime::scene_lighting::DiffusePacket)->*mut c_void;
    fn platinum_game_draw_status(handle:*mut c_void,covered:*mut u32,gpu_us:*mut u64)->i32;
    fn platinum_game_draw_release(handle:*mut c_void);
    fn platinum_game_preview_show(target:*mut c_void,draw:*mut c_void,aspect:f32)->i32;
    fn platinum_game_preview_hide();
}
fn format_code(f:Format)->i32{match f{
    Format::Rgba8=>0,Format::Rgba8Srgb=>1,Format::R8=>2,Format::R8Snorm=>3,Format::Rg8=>4,Format::Rg8Snorm=>5,
    Format::Bc1=>6,Format::Bc1Srgb=>7,Format::Bc2=>8,Format::Bc2Srgb=>9,Format::Bc3=>10,Format::Bc3Srgb=>11,
    Format::Bc4=>12,Format::Bc4Snorm=>13,Format::Bc5=>14,Format::Bc5Snorm=>15,Format::Bc7=>16,Format::Bc7Srgb=>17,
}}
pub(crate) fn texture_supported(f:Format)->bool{unsafe{platinum_game_texture_supported(format_code(f))!=0}}
struct Resource{raw:NonNull<c_void>,_owner:PhantomData<Rc<()>>}
impl Resource{
    fn new(bytes:&[u8],staging:*mut c_void)->Result<(Self,usize),gpu_residency::Error>{
        let mut actual=0;let raw=unsafe{platinum_game_mesh_allocate(bytes.as_ptr(),bytes.len(),staging,&mut actual)};
        Ok((Self{raw:NonNull::new(raw).ok_or(gpu_residency::Error::Allocation)?,_owner:PhantomData},actual))
    }
    fn texture(t:&PreparedTexture,staging:*mut c_void)->Result<(Self,usize),gpu_residency::Error>{
        let format=format_code(t.layout().desc.format);
        let mut mips=[Mip::default();15];
        for (dst,src) in mips.iter_mut().zip(t.layout().mips()){
            *dst=Mip{width:src.width,height:src.height,offset:src.offset,row:src.row_bytes,bytes:src.bytes};
        }
        let mut actual=0;let raw=unsafe{platinum_game_texture_allocate(t.bytes().as_ptr(),t.bytes().len(),mips.as_ptr(),t.layout().mips().len(),format,staging,&mut actual)};
        Ok((Self{raw:NonNull::new(raw).ok_or(gpu_residency::Error::Allocation)?,_owner:PhantomData},actual))
    }
    fn start(&self)->bool{unsafe{platinum_game_upload_start(self.raw.as_ptr())!=0}}
    fn status(&self)->(i32,u64){let mut us=0;let status=unsafe{platinum_game_upload_status(self.raw.as_ptr(),&mut us)};(status,us)}
}
impl Drop for Resource{fn drop(&mut self){unsafe{platinum_game_upload_release(self.raw.as_ptr())}}}
// One owner-side reusable shared source/readback pair. Its full capacity
// stays charged independently of the private destination's residency.
struct Staging{raw:NonNull<c_void>,capacity:usize,actual:usize,_charge:Reservation}
impl Staging{
    fn new(b:&Budget,capacity:usize)->Option<Self>{
        let charge=b.reserve(Class::Transfer,capacity.checked_mul(2)?).ok()?;
        let mut actual=0;
        let raw=NonNull::new(unsafe{platinum_game_staging_allocate(capacity,&mut actual)})?;
        let s=Self{raw,capacity,actual,_charge:charge};
        if actual==0||actual>s._charge.bytes(){return None;}
        Some(s)
    }
}
impl Drop for Staging{fn drop(&mut self){unsafe{platinum_game_staging_release(self.raw.as_ptr())}}}
struct Pending{token:UploadToken,key:AssetKey,ticket:WorkTicket,compressed:bool,stage:Option<Staging>,trim_stage:bool}
fn texture_staging_bytes(t:&PreparedTexture)->Option<usize>{
    t.layout().mips().iter().try_fold(0usize,|sum,m|{
        if m.row_bytes==0||m.bytes%m.row_bytes!=0{return None;}
        let row=m.row_bytes.checked_add(255)?&!255;
        sum.checked_add(row.checked_mul(m.bytes/m.row_bytes)?)
    })
}
const DRAW_GROUPS:usize=8;
#[repr(C)]
#[derive(Clone,Copy)]
struct NativeGroup{mesh:*mut c_void,texture:*mut c_void,rows:*const f32,instances:usize,index_offset:usize,index_count:usize,wide:i32,cutoff:f32,base:[f32;4],material:u32,layer_count:u32,layers:[*mut c_void;6]}
const _:()=assert!(std::mem::size_of::<NativeGroup>()==128);
const EMPTY_NATIVE_GROUP:NativeGroup=NativeGroup{mesh:std::ptr::null_mut(),texture:std::ptr::null_mut(),rows:std::ptr::null(),instances:0,index_offset:0,index_count:0,wide:0,cutoff:0.,base:[1.;4],material:0,layer_count:0,layers:[std::ptr::null_mut();6]};
use platinum_runtime::graphics_target_reference::{RigidUniform,ViewUniform};
use platinum_runtime::material_reference::{self as pm,MaterialUniform};
static PHASE4_LIBRARY:&[u8]=include_bytes!(concat!(env!("OUT_DIR"),"/platinum_phase4.metallib"));
thread_local!{static DFG_SOURCE:RefCell<Option<Box<[u8]>>>=const{RefCell::new(None)};}
// The vendored renderer's real LUT handle is known before the first asset
// extraction. Capture only its exact supported descriptor; never recover a
// default image, invent coefficients, or read pixels back from the GPU.
pub(crate) fn capture_dfg_source(app:&bevy::prelude::App){
    use bevy::{image::{ImageSampler,ImageAddressMode as A,ImageFilterMode as F},prelude::{Assets,Image},render::{RenderApp,render_resource::{TextureFormat,TextureDimension}}};
    let source=(||{
        let lut=app.get_sub_app(RenderApp)?.world().get_resource::<bevy::pbr::DfgLut>()?;
        let image=app.world().get_resource::<Assets<Image>>()?.get(&lut.texture)?;
        let d=&image.texture_descriptor;
        if d.format!=TextureFormat::Rg16Float||d.dimension!=TextureDimension::D2||d.size.width!=64||d.size.height!=64||d.size.depth_or_array_layers!=1||d.mip_level_count!=1||d.sample_count!=1||image.texture_view_descriptor.is_some(){return None;}
        let ImageSampler::Descriptor(s)=&image.sampler else{return None;};
        if s.address_mode_u!=A::ClampToEdge||s.address_mode_v!=A::ClampToEdge||s.address_mode_w!=A::ClampToEdge||s.min_filter!=F::Linear||s.mag_filter!=F::Linear||s.anisotropy_clamp!=1||s.lod_min_clamp!=0.||s.lod_max_clamp<0.||s.compare.is_some()||s.border_color.is_some(){return None;}
        let bytes=image.data.as_deref()?;
        if bytes.len()!=64*64*4{return None;}
        // RG16Float must contain finite nonnegative coefficients. Zero is
        // legal in one channel; the shader gates their sum independently.
        if bytes.chunks_exact(2).any(|b|{let v=u16::from_le_bytes([b[0],b[1]]);v&0x8000!=0||v&0x7c00==0x7c00}){return None;}
        Some(bytes.to_vec().into_boxed_slice())
    })();
    crate::ios_platform::append_diagnostics(format!("Platinum phase4 DFG source captured_bytes={} meaning=source_LUT_not_GPU_specular_validation\n",source.as_ref().map_or(0,|b|b.len())));
    DFG_SOURCE.with(|slot|*slot.borrow_mut()=source);
}
fn phase4_prepare()->bool{
    let source=DFG_SOURCE.with(|slot|slot.borrow_mut().take());
    let (ptr,len)=source.as_deref().map_or((std::ptr::null(),0),|b|(b.as_ptr(),b.len()));
    !PHASE4_LIBRARY.is_empty()&&unsafe{platinum_game_phase4_prepare(PHASE4_LIBRARY.as_ptr(),PHASE4_LIBRARY.len(),ptr,len)}!=0
}
#[repr(C)]
#[derive(Clone,Copy)]
struct NativePhase4Group{
    mesh:*mut c_void,diffuse:*mut c_void,normal:*mut c_void,rigid:*const RigidUniform,
    instances:usize,index_offset:usize,index_count:usize,wide:u32,xy:u32,material:MaterialUniform,diffuse_sampler:u32,normal_sampler:u32,specular_mask:u32,specular_allowed:u32,
}
const _:()=assert!(std::mem::size_of::<NativePhase4Group>()==192&&std::mem::offset_of!(NativePhase4Group,material)==64&&std::mem::offset_of!(NativePhase4Group,diffuse_sampler)==176);
const EMPTY_PHASE4:NativePhase4Group=NativePhase4Group{mesh:std::ptr::null_mut(),diffuse:std::ptr::null_mut(),normal:std::ptr::null_mut(),rigid:std::ptr::null(),instances:0,index_offset:0,index_count:0,wide:0,xy:0,material:MaterialUniform{base:[0.;4],emissive:[0.;4],parameters:[0.;4],uv_rows:[[0.;4];2],emissive_rule:[0.;4],flags:[0;4]},diffuse_sampler:0,normal_sampler:0,specular_mask:0,specular_allowed:0};
const EMPTY_RIGID:RigidUniform=RigidUniform{world_rows:[[0.;4];3],normal_rows:[[0.;4];3],orientation:[0.;4]};
#[derive(Clone,Copy)]
pub(crate) struct Phase4Normal{pub key:AssetKey,pub xy:bool,pub mask:bool,pub sampler:Option<u32>}
pub(crate) struct DrawGroup{pub key:AssetKey,pub texture:Option<AssetKey>,pub material:Option<([f32;4],f32)>,pub layers:[Option<AssetKey>;6],pub layer_count:u32,pub billboard_camera:Option<[f32;3]>,pub source_mesh:Option<AssetId<Mesh>>,pub layout:platinum_runtime::world_asset::Layout,pub matrices:[[[f32;4];4];8],pub rigid:[Option<RigidUniform>;8],pub phase4_material:Option<platinum_runtime::material_reference::MaterialUniform>,pub phase4_normal:Option<Phase4Normal>,pub phase4_sampler:Option<u32>,pub count:usize}
struct Pins{mesh:AssetKey,texture:Option<AssetKey>,layers:[Option<AssetKey>;6],_mesh:FrameLease<Resource>,_texture:Option<FrameLease<Resource>>,_layers:[Option<FrameLease<Resource>>;6],phase4_normal:Option<(Phase4Normal,FrameLease<Resource>)>}
const TARGET_CEILING:usize=512*1024;
struct Target{raw:NonNull<c_void>,actual:usize,_charge:Reservation}
impl Target{
    fn new(b:&Budget)->Option<Self>{
        let charge=b.reserve(Class::Frame,TARGET_CEILING).ok()?;
        let mut actual=0;
        let raw=NonNull::new(unsafe{platinum_game_target_allocate(&mut actual)})?;
        let target=Self{raw,actual,_charge:charge};
        if actual==0||actual>TARGET_CEILING{return None;}
        Some(target)
    }
}
impl Drop for Target{fn drop(&mut self){unsafe{platinum_game_target_release(self.raw.as_ptr())}}}
struct Draw{
    raw:NonNull<c_void>,ticket:WorkTicket,pins:[Option<Pins>;DRAW_GROUPS],target:Option<Target>,
    revoked:bool,trim_target:bool,
}
impl Drop for Draw{fn drop(&mut self){unsafe{platinum_game_draw_release(self.raw.as_ptr())}}}
pub(crate) struct Uploads{
    scope:&'static str,paused:bool,pause_count:u64,upload_credits:Credits,draw_credit:Credits,compressed_verified:u64,upload_gpu_us:u64,upload_timed:u64,draw_gpu_us:u64,draw_timed:u64,
    staging:[Option<Staging>;MAX_PENDING],stage_allocations:u64,stage_reuses:u64,stage_trims:u64,stage_fallback:u64,
    target:Option<Target>,target_allocations:u64,target_reuses:u64,target_trims:u64,target_peak:usize,
    unified_offers:u64,
    draw:Option<Draw>,draw_submitted:u64,draw_completed:u64,draw_pixels:u64,draw_nonempty:u64,draw_failed:u64,draw_revoked:u64,draw_textured:u64,draw_instances:u64,draw_multi:u64,draw_groups:u64,draw_multigroup:u64,
    table:Residency<Resource>,pending:Vec<Pending>,budget:Budget,slots:usize,
    submitted:u64,verified:u64,failed:u64,revoked:u64,denied:u64,texture_submitted:u64,texture_verified:u64,allocation_attempts:u64,evicted:u64,
}
impl Uploads{
    pub(crate) fn new(scope:&'static str)->Option<Self>{
        Self::with_slots(scope,SLOTS)
    }
    pub(crate) fn with_slots(scope:&'static str,slots:usize)->Option<Self>{
        if !(1..=8).contains(&slots){return None;}
        let n=slots*CEILING+1024*1024;let budget=Budget::new(Limits{total:n,classes:[n;CLASS_COUNT]}).ok()?;
        let table=Residency::new(&budget,slots).ok()?;let mut pending=Vec::new();pending.try_reserve_exact(MAX_PENDING).ok()?;
        Some(Self{scope,paused:false,pause_count:0,upload_credits:Credits::new(0),draw_credit:Credits::new(0),compressed_verified:0,upload_gpu_us:0,upload_timed:0,draw_gpu_us:0,draw_timed:0,staging:std::array::from_fn(|_|None),stage_allocations:0,stage_reuses:0,stage_trims:0,stage_fallback:0,target:None,target_allocations:0,target_reuses:0,target_trims:0,target_peak:0,unified_offers:0,draw:None,draw_submitted:0,draw_completed:0,draw_pixels:0,draw_nonempty:0,draw_failed:0,draw_revoked:0,draw_textured:0,draw_instances:0,draw_multi:0,draw_groups:0,draw_multigroup:0,table,pending,budget,slots,submitted:0,verified:0,failed:0,revoked:0,denied:0,texture_submitted:0,texture_verified:0,allocation_attempts:0,evicted:0})
    }
    /// Sample-boundary guard; no per-frame system memory queries. Preserve
    /// completion polling while suspended, with conservative recovery hysteresis.
    pub(crate) fn allow_sample(&mut self)->bool{
        let thermal=crate::ios_platform::thermal_state();
        let headroom=unsafe{os_proc_available_memory()}/(1024*1024);
        let allow=thermal.is_some_and(|v|v<2)&&headroom>=if self.paused{384}else{256};
        if !allow&&!self.paused{self.pause_count+=1;self.reset();}
        if self.paused==allow{crate::ios_platform::append_diagnostics(format!("Platinum native guard scope={} paused={} thermal={thermal:?} headroom_mib={headroom} {}\n",self.scope,!allow,self.report()));}
        self.paused=!allow;if !allow{world_guard_pause();}
        self.upload_credits.refill(if allow{2}else{0});self.draw_credit.refill(if allow{1}else{0});allow
    }
    pub(crate) fn revoke_draw(&mut self){world_revoke(self.scope,None);if let Some(d)=&mut self.draw{d.revoked=true;}}
    pub(crate) fn reset(&mut self){
        world_revoke(self.scope,None);
        self.trim_idle_staging();for p in &mut self.pending{p.trim_stage=true;}
        if self.target.take().is_some(){self.target_trims+=1;}
        if let Some(d)=&mut self.draw{d.revoked=true;d.trim_target=true;}
        self.table.trim_all();while self.table.collect_one(){}
    }
    pub(crate) fn invalidate(&mut self,key:AssetKey){world_revoke(self.scope,Some(key.key));if let Some(d)=&mut self.draw{if d.pins.iter().flatten().any(|p|p.mesh.key==key.key||p.texture.is_some_and(|t|t.key==key.key)||p.layers.iter().flatten().any(|t|t.key==key.key)){d.revoked=true;}}self.table.invalidate_asset(key.key);while self.table.collect_one(){}}
    pub(crate) fn poll(&mut self,r:&Runtime,mut current:impl FnMut(AssetKey)->bool){
        let mut changed=false;
        self.table.invalidate_stale(r);
        world_validate(self.scope,r,&mut current);
        if let Some(d)=&mut self.draw{
            if !r.accepts(d.ticket)||d.pins.iter().flatten().any(|p|!current(p.mesh)||p.texture.is_some_and(|k|!current(k))||p.layers.iter().flatten().any(|&k|!current(k))){d.revoked=true;}
            let mut covered=0;let mut us=0;let status=unsafe{platinum_game_draw_status(d.raw.as_ptr(),&mut covered,&mut us)};
            if status!=1{
                changed=true;self.draw_completed+=1;
                if status==2&&us>0{self.draw_gpu_us=self.draw_gpu_us.saturating_add(us);self.draw_timed+=1;}
                if status!=2{self.draw_failed+=1;}else if d.revoked{self.draw_revoked+=1;}else{self.draw_pixels+=u64::from(covered);if covered!=0{self.draw_nonempty+=1;}}
                // Reclaim only after native status proves completion, including
                // CPU readback consumption. Never retain across a reset or failed command.
                if let Some(target)=d.target.take(){
                    if status==2&&!d.trim_target&&!self.paused&&r.accepts(d.ticket){self.target=Some(target);}
                    else{self.target_trims+=1;drop(target);}
                }
                self.draw=None;
            }
        }
        let mut i=0;
        while i<self.pending.len(){
            let (status,us)=self.table.completion_resource(self.pending[i].token).map_or((-1,0),Resource::status);
            if status==1{i+=1;continue;}
            let p=self.pending.swap_remove(i);changed=true;let ok=status==2;
            if ok&&us>0{self.upload_gpu_us=self.upload_gpu_us.saturating_add(us);self.upload_timed+=1;}
            if ok&&p.compressed{self.compressed_verified+=1;}
            if ok{self.verified+=1;if p.key.key>=TEXTURE_DOMAIN{self.texture_verified+=1;}}else{self.failed+=1;}
            if self.table.complete(r,p.token,current(p.key).then_some(p.key),ok)!=Ok(true){self.revoked+=1;}
            if let Some(stage)=p.stage{
                if ok&&!p.trim_stage&&!self.paused&&r.accepts(p.ticket){
                    if let Some(slot)=self.staging.iter_mut().find(|s|s.is_none()){*slot=Some(stage);}else{self.stage_trims+=1;}
                }else{self.stage_trims+=1;}
            }
        }
        while self.table.collect_one(){}
        if changed{crate::ios_platform::append_diagnostics(format!("Platinum native completion scope={} {}\n",self.scope,self.report()));}
    }
    pub(crate) fn mesh(&mut self,r:&Runtime,t:WorkTicket,key:AssetKey,bytes:&[u8]){
        if key.key<TEXTURE_DOMAIN{self.admit(r,t,key,false,bytes.len().checked_add(3).map(|n|n&!3),|stage|Resource::new(bytes,stage));}
    }
    pub(crate) fn texture(&mut self,r:&Runtime,t:WorkTicket,key:AssetKey,texture:&PreparedTexture){
        if key.key>=TEXTURE_DOMAIN{self.admit(r,t,key,texture.layout().desc.format.compressed(),texture_staging_bytes(texture),|stage|Resource::texture(texture,stage));}
    }
    pub(crate) fn prefer(&mut self,t:WorkTicket,wanted:&[AssetKey]){
        world_validate_keys(self.scope,t,wanted);
        self.evicted+=self.table.retain_wanted(t,wanted) as u64;while self.table.collect_one(){}
    }
    fn trim_idle_staging(&mut self){
        for stage in &mut self.staging{if stage.take().is_some(){self.stage_trims+=1;}}
    }
    fn take_staging(&mut self,bytes:Option<usize>)->Option<(Staging,bool)>{
        let Some(n)=bytes.filter(|&n|n>0&&n<=STAGING_MAX)else{return None;};
        let capacity=n.max(STAGING_MIN).next_power_of_two();
        if let Some(i)=self.staging.iter().enumerate().filter_map(|(i,s)|s.as_ref().filter(|s|s.capacity>=capacity).map(|s|(i,s.capacity))).min_by_key(|&(_,c)|c).map(|(i,_)|i){
            return self.staging[i].take().map(|s|(s,true));
        }
        // Bound idle plus submitted pairs to two, even during size growth.
        let live=self.pending.iter().filter(|p|p.stage.is_some()).count()+self.staging.iter().flatten().count();
        if live>=MAX_PENDING{
            let i=self.staging.iter().position(Option::is_some)?;
            self.staging[i]=None;self.stage_trims+=1;
        }
        let s=Staging::new(&self.budget,capacity)?;
        self.stage_allocations+=1;Some((s,false))
    }
    fn admit(&mut self,r:&Runtime,t:WorkTicket,key:AssetKey,compressed:bool,staging_bytes:Option<usize>,mut make:impl FnMut(*mut c_void)->Result<(Resource,usize),gpu_residency::Error>){
        if self.paused||!r.accepts(t)||self.failed>=3||self.pending.len()>=MAX_PENDING||self.table.stats().occupied>=self.slots||self.table.contains(t,key){return;}
        if !self.upload_credits.take(){return;}
        self.allocation_attempts=self.allocation_attempts.saturating_add(1);
        let (mut stage,reused)=match self.take_staging(staging_bytes){Some((s,reused))=>(Some(s),reused),None=>(None,false)};
        let mut result=if let Some(s)=&stage{self.table.begin(r,t,key,POOLED_PRIVATE_CEILING,||make(s.raw.as_ptr()))}else{Err(gpu_residency::Error::Allocation)};
        if result.is_err(){
            // Preserve the original allocation path for large padding, private
            // allocation size, or staging admission failure. No queued GPU work
            // exists on these errors; discard the pair before the retry.
            if stage.take().is_some(){self.stage_trims+=1;}
            self.trim_idle_staging();self.stage_fallback+=1;
            result=self.table.begin(r,t,key,CEILING,||make(std::ptr::null_mut()));
        }
        match result{
            Ok(token)=>{
                if self.table.uploading(token).is_some_and(Resource::start){
                    if stage.is_some()&&reused{self.stage_reuses+=1;}
                    self.pending.push(Pending{token,key,ticket:t,compressed,stage,trim_stage:false});
                    self.submitted+=1;if key.key>=TEXTURE_DOMAIN{self.texture_submitted+=1;}
                }else{
                    self.failed+=1;let _=self.table.complete(r,token,None,false);while self.table.collect_one(){}
                    if stage.is_some(){self.stage_trims+=1;}
                }
            }
            Err(gpu_residency::Error::Duplicate)=>{},
            Err(_)=>self.denied+=1,
        }
    }
    pub(crate) fn ready(&self,r:&Runtime,t:WorkTicket,k:AssetKey)->bool{self.table.pin(r,t,k).is_some()}
    pub(crate) fn draw(&mut self,r:&Runtime,t:WorkTicket,groups:&[DrawGroup])->bool{self.draw_inner(r,t,groups,false)}
    pub(crate) fn draw_resident(&mut self,r:&Runtime,t:WorkTicket,groups:&[DrawGroup])->bool{self.draw_inner(r,t,groups,true)}
    fn draw_inner(&mut self,r:&Runtime,t:WorkTicket,groups:&[DrawGroup],resident:bool)->bool{
        if self.paused||groups.is_empty()||groups.len()>DRAW_GROUPS||self.draw.is_some()||self.draw_failed>=3||(!resident&&!self.draw_credit.take()){return false;}
        let mut pins:[Option<Pins>;DRAW_GROUPS]=std::array::from_fn(|_|None);
        let mut native=[EMPTY_NATIVE_GROUP;DRAW_GROUPS];
        let mut instances=0u64;let mut textured=0u64;let mut multi=false;
        for (i,g) in groups.iter().enumerate(){
            if g.count==0||g.count>8{return false;}
            let Some(mesh)=self.table.pin(r,t,g.key)else{return false;};
            // Required material dependencies cannot silently become flat geometry.
            let texture=match g.texture{Some(k)=>{let Some(pin)=self.table.pin(r,t,k)else{return false;};Some((k,pin))},None=>None};
            let (mut base,cutoff)=g.material.unwrap_or(([1.;4],0.));
            if let Some(c)=g.billboard_camera{if g.layer_count!=0||g.count!=1||texture.is_none()||g.material.is_none()||!c.iter().all(|v|v.is_finite()){return false;}base=[c[0],c[1],c[2],1.];}
            let n=g.layer_count as usize;if n>6||n>0&&(g.material.is_none()||texture.is_none())||g.layers[n..].iter().any(Option::is_some){return false;}
            let mut layer_pins:[Option<FrameLease<Resource>>;6]=std::array::from_fn(|_|None);
            let mut layer_ptrs=[std::ptr::null_mut();6];
            for j in 0..n{let Some(k)=g.layers[j]else{return false;};let Some(pin)=self.table.pin(r,t,k)else{return false;};layer_ptrs[j]=pin.resource().raw.as_ptr();layer_pins[j]=Some(pin);}
            native[i]=NativeGroup{mesh:mesh.resource().raw.as_ptr(),texture:texture.as_ref().map_or(std::ptr::null_mut(),|(_,p)|p.resource().raw.as_ptr()),rows:g.matrices.as_ptr().cast(),instances:g.count,index_offset:g.layout.index_offset,index_count:g.layout.index_count as usize,wide:i32::from(g.layout.index_format==platinum_runtime::world_asset::IndexFormat::U32),cutoff,base,material:if g.billboard_camera.is_some(){3}else if n>0{2}else{u32::from(g.material.is_some())},layer_count:g.layer_count,layers:layer_ptrs};
            instances+=g.count as u64;multi|=g.count>1;
            if texture.is_some(){textured+=1;}
            let (texture_key,texture)=match texture{Some((k,p))=>(Some(k),Some(p)),None=>(None,None)};
            let phase4_normal=if resident{None}else{g.phase4_normal.and_then(|n|self.table.pin(r,t,n.key).map(|p|(n,p)))};
            pins[i]=Some(Pins{mesh:g.key,texture:texture_key,layers:g.layers,_mesh:mesh,_texture:texture,_layers:layer_pins,phase4_normal});
        }
        // Move exact residency pins and inline matrices into the shared pass.
        if let Some(accepted)=world_offer(self.scope,t,groups,&native,&mut pins){if accepted{self.unified_offers+=1;}return accepted;}
        // Resident draws are never allowed to fall back to independent commands.
        if resident{return false;}
        let reused=self.target.is_some();
        let target=match self.target.take(){Some(t)=>t,None=>{
            let Some(t)=Target::new(&self.budget)else{self.draw_failed+=1;return false;};
            self.target_allocations+=1;self.target_peak=self.target_peak.max(t.actual);t
        }};
        // The target is exclusively owned by the in-flight draw. Native encoder
        // copies all matrices and retains resources before return.
        let raw=unsafe{platinum_game_draw(target.raw.as_ptr(),native.as_ptr(),groups.len())};
        let Some(raw)=NonNull::new(raw)else{self.draw_failed+=1;self.target_trims+=1;return false;};
        if reused{self.target_reuses+=1;}
        self.draw_submitted+=1;self.draw_instances+=instances;self.draw_groups+=groups.len() as u64;
        if multi{self.draw_multi+=1;}if groups.len()>1{self.draw_multigroup+=1;}if textured!=0{self.draw_textured+=1;}
        self.draw=Some(Draw{raw,ticket:t,pins,target:Some(target),revoked:false,trim_target:false});true
    }
    pub(crate) fn report(&self)->String{
        let s=self.table.stats();let target=self.target.as_ref().or_else(||self.draw.as_ref().and_then(|d|d.target.as_ref()));let stages=self.staging.iter().flatten().chain(self.pending.iter().filter_map(|p|p.stage.as_ref()));let (stage_count,stage_bytes,stage_charged)=stages.fold((0usize,0usize,0usize),|(n,a,c),s|(n+1,a+s.actual,c+s._charge.bytes()));format!("gpu_submitted={} gpu_verified={} gpu_failed={} gpu_revoked={} gpu_denied={} gpu_ready={} gpu_pending={} gpu_retiring={} gpu_charged={} gpu_peak={} gpu_texture_submitted={} gpu_texture_verified={} draw_submitted={} draw_completed={} draw_nonempty={} draw_pixels={} draw_textured={} draw_failed={} draw_revoked={} draw_pending={} draw_instances={} draw_multi={} draw_groups={} draw_multigroup={} allocation_attempts={} gpu_evicted={} gpu_compressed_verified={} upload_gpu_us={} upload_timed={} draw_gpu_us={} draw_timed={} guard_pauses={} target_allocations={} target_reuses={} target_trims={} target_actual_bytes={} target_charged_bytes={} target_peak_bytes={} staging_allocations={} staging_reuses={} staging_trims={} staging_fallback={} staging_pairs={} staging_actual_bytes={} staging_charged_bytes={} unified_offers={}",self.submitted,self.verified,self.failed,self.revoked,self.denied,s.ready,s.pending,s.retiring,s.charged_bytes,self.budget.snapshot().peak,self.texture_submitted,self.texture_verified,self.draw_submitted,self.draw_completed,self.draw_nonempty,self.draw_pixels,self.draw_textured,self.draw_failed,self.draw_revoked,usize::from(self.draw.is_some()),self.draw_instances,self.draw_multi,self.draw_groups,self.draw_multigroup,self.allocation_attempts,self.evicted,self.compressed_verified,self.upload_gpu_us,self.upload_timed,self.draw_gpu_us,self.draw_timed,self.pause_count,self.target_allocations,self.target_reuses,self.target_trims,target.map_or(0,|t|t.actual),target.map_or(0,|t|t._charge.bytes()),self.target_peak,self.stage_allocations,self.stage_reuses,self.stage_trims,self.stage_fallback,stage_count,stage_bytes,stage_charged,self.unified_offers)
    }
}

// Unified owner-thread pass; resource identity includes owner scope.
const WORLD_GROUPS:usize=16;
// Stable telemetry order: objects, terrain/LOD, folded terrain, distant
// billboards, other. Counts describe encoded groups, not pixel attribution.
fn world_scope_index(scope:&str)->usize{match scope{"objects"=>0,"terrain_lod"=>1,"folded_terrain"=>2,"distant_billboards"=>3,_=>4}}
struct WorldGroup{
    scope:&'static str,native:NativeGroup,matrices:[[[f32;4];4];8],
    pins:Pins,source:Option<AssetId<Mesh>>,rigid:[Option<RigidUniform>;8],phase4_material:Option<platinum_runtime::material_reference::MaterialUniform>,phase4_sampler:Option<u32>,
}
impl WorldGroup{
    fn has_key(&self,key:u64)->bool{self.pins.mesh.key==key||self.pins.texture.is_some_and(|k|k.key==key)||self.pins.layers.iter().flatten().any(|k|k.key==key)}
    fn current(&self,current:&mut impl FnMut(AssetKey)->bool)->bool{
        if !current(self.pins.mesh){return false;}
        if let Some(k)=self.pins.texture{if !current(k){return false;}}
        self.pins.layers.iter().flatten().all(|&k|current(k))
    }
}
struct WorldFlight{
    raw:NonNull<c_void>,ticket:WorkTicket,aspect:f32,resident:bool,gpu_only:bool,phase4_view:Option<ViewUniform>,phase4_lights:Option<platinum_runtime::scene_lighting::LightSample>,phase4_revoked:bool,phase4_encoded:bool,phase4_lit:bool,phase4_normal_draws:usize,groups:[Option<WorldGroup>;WORLD_GROUPS],target:Option<Target>,revoked:bool,trim:bool,
}
impl Drop for WorldFlight{fn drop(&mut self){unsafe{platinum_game_draw_release(self.raw.as_ptr())}}}
#[derive(Clone,Copy)]
struct PreviewKeys{scope:&'static str,mesh:AssetKey,texture:Option<AssetKey>,layers:[Option<AssetKey>;6]}
impl PreviewKeys{
    fn from_group(g:&WorldGroup)->Self{Self{scope:g.scope,mesh:g.pins.mesh,texture:g.pins.texture,layers:g.pins.layers}}
    fn has_key(&self,key:u64)->bool{self.mesh.key==key||self.texture.is_some_and(|k|k.key==key)||self.layers.iter().flatten().any(|k|k.key==key)}
    fn current(&self,check:&mut impl FnMut(AssetKey)->bool)->bool{
        if !check(self.mesh){return false;}
        if let Some(k)=self.texture{if !check(k){return false;}}
        self.layers.iter().flatten().all(|&k|check(k))
    }
}
// Separate estimated layer allowance: two 128x128 drawable textures plus
// alignment/driver headroom. Not an assertion of measured IOSurface bytes.
const PRESENT_CEILING:usize=512*1024;
struct GpuPresent{raw:NonNull<c_void>,target:Option<Target>,ticket:WorkTicket,trim:bool,charge:Option<Reservation>}
impl Drop for GpuPresent{fn drop(&mut self){unsafe{platinum_game_gpu_preview_release(self.raw.as_ptr())}}}
struct WorldPass{
    aspect:f32,phase4_view:Option<ViewUniform>,phase4_lights:Option<platinum_runtime::scene_lighting::LightSample>,phase4_views:u64,phase4_instances:u64,phase4_rejected:u64,phase4_materials:u64,phase4_basic:u64,phase4_requirements:u32,phase4_normal_completed:u64,phase4_normal_revoked:u64,phase4_frame_metadata:u64,phase4_draw_submitted:u64,phase4_draw_completed:u64,phase4_draw_failed:u64,phase4_draw_revoked:u64,phase4_draw_pixels:u64,phase4_draw_normal_groups:u64,phase4_draw_skipped:u64,phase4_lit_submitted:u64,phase4_lit_completed:u64,phase4_lit_unavailable:u64,phase4_library_ready:Option<bool>,preview:[Option<PreviewKeys>;WORLD_GROUPS],preview_ticket:Option<WorkTicket>,preview_shown:u64,preview_hidden:u64,preview_failed:u64,
    budget:Budget,target:Option<Target>,flight:Option<WorldFlight>,present:Option<GpuPresent>,preview_charge:Option<Reservation>,
    gpu_only_submitted:u64,gpu_only_accepted:u64,coverage_samples:u64,gpu_present_submitted:u64,gpu_present_completed:u64,gpu_present_failed:u64,gpu_present_revoked:u64,gpu_present_us:u64,
    pending:[Option<WorldGroup>;WORLD_GROUPS],collecting:bool,blocked:bool,ticket:Option<WorkTicket>,
    submitted:u64,completed:u64,revoked:u64,failed:u64,nonempty:u64,pixels:u64,gpu_us:u64,timed:u64,
    mixed:u64,groups:u64,overlap:u64,skipped:u64,allocations:u64,reuses:u64,trims:u64,
    scope_submitted:[u64;5],scope_accepted:[u64;5],resident:bool,resident_submitted:u64,resident_accepted:u64,resident_revoked:u64,
}
impl WorldPass{
    fn new()->Option<Self>{
        let n=TARGET_CEILING+if crate::ios_platform::platinum_gpu_preview_enabled(){PRESENT_CEILING}else{0};
        let b=Budget::new(Limits{total:n,classes:[n;CLASS_COUNT]}).ok()?;
        Some(Self{aspect:1.,phase4_view:None,phase4_lights:None,phase4_views:0,phase4_instances:0,phase4_rejected:0,phase4_materials:0,phase4_basic:0,phase4_requirements:0,phase4_normal_completed:0,phase4_normal_revoked:0,phase4_frame_metadata:0,phase4_draw_submitted:0,phase4_draw_completed:0,phase4_draw_failed:0,phase4_draw_revoked:0,phase4_draw_pixels:0,phase4_draw_normal_groups:0,phase4_draw_skipped:0,phase4_lit_submitted:0,phase4_lit_completed:0,phase4_lit_unavailable:0,phase4_library_ready:None,preview:[None;WORLD_GROUPS],preview_ticket:None,preview_shown:0,preview_hidden:0,preview_failed:0,budget:b,target:None,flight:None,present:None,preview_charge:None,gpu_only_submitted:0,gpu_only_accepted:0,coverage_samples:0,gpu_present_submitted:0,gpu_present_completed:0,gpu_present_failed:0,gpu_present_revoked:0,gpu_present_us:0,pending:std::array::from_fn(|_|None),collecting:false,blocked:false,ticket:None,submitted:0,completed:0,revoked:0,failed:0,nonempty:0,pixels:0,gpu_us:0,timed:0,mixed:0,groups:0,overlap:0,skipped:0,allocations:0,reuses:0,trims:0,scope_submitted:[0;5],scope_accepted:[0;5],resident:false,resident_submitted:0,resident_accepted:0,resident_revoked:0})
    }
    fn clear_pending(&mut self){for p in &mut self.pending{*p=None;}}
    fn hide_preview(&mut self){if self.preview_ticket.take().is_some(){unsafe{platinum_game_preview_hide()};self.preview.fill(None);self.preview_charge=None;self.preview_hidden+=1;}}
    fn trim(&mut self){self.hide_preview();if self.target.take().is_some(){self.trims+=1;}if let Some(f)=&mut self.flight{f.revoked=true;f.trim=true;}if let Some(p)=&mut self.present{p.trim=true;}}
    fn report(&self){
        let target=self.target.as_ref().or_else(||self.flight.as_ref().and_then(|f|f.target.as_ref())).or_else(||self.present.as_ref().and_then(|p|p.target.as_ref()));
        crate::ios_platform::append_diagnostics(format!("Platinum phase4 material metadata_groups={} basic_color_groups={} requirements_seen=0x{:x} meaning=source_metadata_not_full_shading_admission\n",self.phase4_materials,self.phase4_basic,self.phase4_requirements));
        crate::ios_platform::append_diagnostics(format!("Platinum phase4 live raster library={:?} embedded_bytes={} submitted={} completed={} failed={} revoked={} covered_pixels={} normal_groups={} skipped={} meaning=live_source_albedo_and_normal_visualization_not_lighting_parity\n",self.phase4_library_ready,PHASE4_LIBRARY.len(),self.phase4_draw_submitted,self.phase4_draw_completed,self.phase4_draw_failed,self.phase4_draw_revoked,self.phase4_draw_pixels,self.phase4_draw_normal_groups,self.phase4_draw_skipped));
        crate::ios_platform::append_diagnostics(format!("Platinum phase4 lighting submitted={} completed={} unavailable={} meaning=unshadowed_exposure_scaled_diffuse_RGBA8_diagnostic_only\n",self.phase4_lit_submitted,self.phase4_lit_completed,self.phase4_lit_unavailable));
        crate::ios_platform::append_diagnostics(format!("Platinum phase4 flight metadata_frames={} normal_pin_groups_completed={} normal_pin_groups_revoked={} meaning=frame_matched_resource_leases_not_phase4_shader_execution\n",self.phase4_frame_metadata,self.phase4_normal_completed,self.phase4_normal_revoked));
        crate::ios_platform::append_diagnostics(format!("Platinum phase4 live_bridge views={} static_instances={} rejected={} meaning=source_packet_metadata_not_phase4_gpu_execution\n",self.phase4_views,self.phase4_instances,self.phase4_rejected));
        crate::ios_platform::append_diagnostics(format!("Platinum unified world submitted={} completed={} revoked={} failed={} nonempty={} pixels={} mixed={} groups={} overlap_removed={} skipped={} gpu_us={} timed={} target_allocations={} target_reuses={} target_trims={} target_actual_bytes={} target_charged_bytes={} pending={} preview_shown={} preview_hidden={} preview_failed={} preview_admitted={} scope_order=objects,terrain_lod,folded_terrain,distant_billboards,other scope_submitted={:?} scope_accepted={:?} resident_submitted={} resident_accepted={} resident_revoked={} gpu_only_submitted={} gpu_only_accepted={} coverage_samples={} gpu_present_submitted={} gpu_present_completed={} gpu_present_failed={} gpu_present_revoked={} gpu_present_us={} gpu_present_pending={} legacy_renderer=true\n",self.submitted,self.completed,self.revoked,self.failed,self.nonempty,self.pixels,self.mixed,self.groups,self.overlap,self.skipped,self.gpu_us,self.timed,self.allocations,self.reuses,self.trims,target.map_or(0,|t|t.actual),self.budget.snapshot().current,usize::from(self.flight.is_some()),self.preview_shown,self.preview_hidden,self.preview_failed,self.preview_ticket.is_some(),self.scope_submitted,self.scope_accepted,self.resident_submitted,self.resident_accepted,self.resident_revoked,self.gpu_only_submitted,self.gpu_only_accepted,self.coverage_samples,self.gpu_present_submitted,self.gpu_present_completed,self.gpu_present_failed,self.gpu_present_revoked,self.gpu_present_us,self.present.is_some()));
    }
}
thread_local!{static WORLD:RefCell<Option<WorldPass>>=const{RefCell::new(None)};}
pub(crate) fn world_begin(r:&Runtime,aspect:f32,phase4_view:Option<ViewUniform>,phase4_lights:Option<platinum_runtime::scene_lighting::LightSample>){
    WORLD.with(|slot|{
        let mut slot=slot.borrow_mut();
        if slot.is_none(){*slot=WorldPass::new();}
        let Some(w)=slot.as_mut()else{return;};w.hide_preview();w.aspect=aspect;w.phase4_view=phase4_view;w.phase4_lights=phase4_lights;w.resident=false;w.clear_pending();w.collecting=true;w.ticket=r.admit_work();w.blocked=w.ticket.is_none()||w.flight.is_some()||w.present.is_some()||w.failed>=3;
    });
}
// Only reuse the existing sampled coordinator. Never allocate a second target
// or start another command while a previous command is in flight.
pub(crate) fn world_begin_resident(r:&Runtime,aspect:f32)->bool{
    let safe=crate::ios_platform::thermal_state().is_some_and(|v|v<2)&&unsafe{os_proc_available_memory()}/(1024*1024)>=384;
    WORLD.with(|slot|{
        let mut slot=slot.borrow_mut();let Some(w)=slot.as_mut()else{return false;};
        if !safe{w.trim();return false;}
        if w.collecting||w.flight.is_some()||w.present.is_some()||w.target.is_none()||w.failed>=3{return false;}
        let Some(ticket)=r.admit_work()else{return false;};
        w.clear_pending();w.aspect=aspect;w.phase4_view=None;w.phase4_lights=None;w.resident=true;w.collecting=true;w.ticket=Some(ticket);w.blocked=false;true
    })
}
pub(crate) fn world_revoke_resident(live_eligible:bool){WORLD.with(|slot|{if let Some(w)=slot.borrow_mut().as_mut(){if let Some(f)=&mut w.flight{if f.resident&&(!live_eligible||f.groups.iter().flatten().any(|g|g.scope=="objects")){f.revoked=true;}}}});}
fn world_offer(scope:&'static str,t:WorkTicket,groups:&[DrawGroup],native:&[NativeGroup;DRAW_GROUPS],pins:&mut [Option<Pins>;DRAW_GROUPS])->Option<bool>{
    WORLD.with(|slot|{
        let mut slot=slot.borrow_mut();let w=slot.as_mut()?;
        if !w.collecting{return None;}
        if w.blocked||w.ticket!=Some(t){return Some(false);}
        if w.pending.iter().filter(|p|p.is_none()).count()<groups.len(){w.skipped+=1;return Some(false);}
        for (i,g) in groups.iter().enumerate(){
            let Some(pin)=pins[i].take()else{w.blocked=true;return Some(false);};
            let Some(dst)=w.pending.iter_mut().find(|p|p.is_none())else{w.blocked=true;return Some(false);};
            let mut n=native[i];n.rows=std::ptr::null();
            *dst=Some(WorldGroup{scope,native:n,matrices:g.matrices,pins:pin,source:g.source_mesh,rigid:g.rigid,phase4_material:g.phase4_material,phase4_sampler:g.phase4_sampler});
        }
        Some(true)
    })
}
fn world_revoke(scope:&'static str,key:Option<u64>){
    WORLD.with(|slot|{if let Some(w)=slot.borrow_mut().as_mut(){
        if w.preview.iter().flatten().any(|g|g.scope==scope&&key.is_none_or(|k|g.has_key(k))){w.hide_preview();}
        let matches=|g:&WorldGroup|g.scope==scope&&key.is_none_or(|k|g.has_key(k));
        for p in &mut w.pending{if p.as_ref().is_some_and(&matches){*p=None;}else if let Some(g)=p{if g.scope==scope&&key.is_some_and(|k|g.pins.phase4_normal.as_ref().is_some_and(|(n,_)|n.key.key==k)){g.pins.phase4_normal=None;}}}
        if let Some(f)=&mut w.flight{if f.groups.iter().flatten().any(matches){f.revoked=true;f.phase4_revoked=true;}
            if f.groups.iter().flatten().any(|g|g.scope==scope&&g.pins.phase4_normal.as_ref().is_some_and(|(n,_)|key.is_none_or(|k|k==n.key.key))){f.phase4_revoked=true;}}

    }});
}
fn world_validate(scope:&'static str,r:&Runtime,current:&mut impl FnMut(AssetKey)->bool){
    WORLD.with(|slot|{if let Some(w)=slot.borrow_mut().as_mut(){
        if w.preview_ticket.is_some_and(|t|!r.accepts(t))||w.preview.iter().flatten().any(|g|g.scope==scope&&!g.current(current)){w.hide_preview();}
        if let Some(f)=&mut w.flight{
            if !r.accepts(f.ticket)||f.groups.iter().flatten().any(|g|g.scope==scope&&!g.current(current)){f.revoked=true;}
            if f.groups.iter().flatten().any(|g|g.scope==scope&&g.pins.phase4_normal.as_ref().is_some_and(|(n,_)|!current(n.key))){f.phase4_revoked=true;}
        }
    }});
}
fn world_validate_keys(scope:&'static str,t:WorkTicket,wanted:&[AssetKey]){
    WORLD.with(|slot|{if let Some(w)=slot.borrow_mut().as_mut(){
        if w.preview_ticket.is_some_and(|v|v!=t)||w.preview.iter().flatten().any(|g|g.scope==scope&&!g.current(&mut |k|wanted.contains(&k))){w.hide_preview();}
        if let Some(f)=&mut w.flight{if f.ticket!=t||f.groups.iter().flatten().any(|g|g.scope==scope&&!g.current(&mut |k|wanted.contains(&k))){f.revoked=true;}
            if f.groups.iter().flatten().any(|g|g.scope==scope&&g.pins.phase4_normal.as_ref().is_some_and(|(n,_)|!wanted.contains(&n.key))){f.phase4_revoked=true;}}
    }});
}
fn world_guard_pause(){
    WORLD.with(|slot|{if let Some(w)=slot.borrow_mut().as_mut(){w.blocked=true;w.clear_pending();w.trim();}});
}
pub(crate) fn world_reset(){
    WORLD.with(|slot|{if let Some(w)=slot.borrow_mut().as_mut(){w.collecting=false;w.blocked=true;w.ticket=None;w.clear_pending();w.trim();}});
}
pub(crate) fn world_poll(r:&Runtime){
    WORLD.with(|slot|{if let Some(w)=slot.borrow_mut().as_mut(){
        if r.admit_work().is_none(){w.trim();}
        if w.preview_ticket.is_some()&&crate::ios_platform::platinum_gpu_preview_enabled()&&unsafe{platinum_game_gpu_preview_current()}==0{w.hide_preview();}
        if let Some(p)=&w.present{
            let mut us=0;let status=unsafe{platinum_game_gpu_preview_status(p.raw.as_ptr(),&mut us)};
            if status==1{return;}
            let Some(mut p)=w.present.take()else{return;};
            let current=w.preview_ticket==Some(p.ticket)&&r.accepts(p.ticket)&&!p.trim;
            if status==2&&current&&unsafe{platinum_game_gpu_preview_reveal(p.raw.as_ptr())}!=0{
                w.gpu_present_completed+=1;w.gpu_present_us=w.gpu_present_us.saturating_add(us);w.preview_shown+=1;
                w.preview_charge=p.charge.take();
            }else{
                if (status==-1||status==2)&&current{w.gpu_present_failed+=1;}else{w.gpu_present_revoked+=1;}
                w.hide_preview();
            }
            if !p.trim&&r.accepts(p.ticket){w.target=p.target.take();}else{w.trims+=1;}
            w.report();
        }
        if let Some(f)=&mut w.flight{
            if !r.accepts(f.ticket){f.revoked=true;f.trim=true;}
            let mut covered=0;let mut us=0;
            let status=unsafe{platinum_game_draw_status(f.raw.as_ptr(),&mut covered,&mut us)};
            if status==1{return;}
            w.completed+=1;
            if f.phase4_encoded{
                if status!=2{w.phase4_draw_failed+=1;}else if f.revoked||f.phase4_revoked{w.phase4_draw_revoked+=1;}else{w.phase4_draw_completed+=1;if f.phase4_lit{w.phase4_lit_completed+=1;}w.phase4_draw_pixels+=u64::from(covered);w.phase4_draw_normal_groups+=f.phase4_normal_draws as u64;}
                if let Some(target)=f.target.take(){if status==2&&!f.trim&&r.accepts(f.ticket){w.target=Some(target);}else{w.trims+=1;}}
                w.flight=None;w.report();return;
            }
            if !f.resident{
                let normals=f.groups.iter().flatten().filter(|g|g.pins.phase4_normal.is_some()).count()as u64;
                if status==2&&!f.revoked&&!f.phase4_revoked{
                    if f.phase4_view.as_ref().is_some_and(ViewUniform::valid)&&f.phase4_lights.is_some(){w.phase4_frame_metadata+=1;}
                    w.phase4_normal_completed+=normals;
                }else{w.phase4_normal_revoked+=normals;}
            }
            if f.resident&&status==2{if f.revoked{w.resident_revoked+=1;}else{w.resident_accepted+=1;}}
            if status==2&&us>0{w.gpu_us=w.gpu_us.saturating_add(us);w.timed+=1;}
            if status!=2{w.failed+=1;}else if f.revoked{w.revoked+=1;}else{
                if f.gpu_only{w.gpu_only_accepted+=1;}else{w.coverage_samples+=1;w.pixels+=u64::from(covered);if covered>0{w.nonempty+=1;}}
                // Successful, non-revoked command, not per-scope visible pixels.
                for g in f.groups.iter().flatten(){let n=&mut w.scope_accepted[world_scope_index(g.scope)];*n=n.saturating_add(1);}
            }
            if let Some(target)=f.target.take(){
                if status==2&&!f.trim&&r.accepts(f.ticket){
                    if f.gpu_only&&!f.resident&&!f.revoked&&crate::ios_platform::platinum_gpu_preview_enabled()&&w.gpu_present_failed<3{
                        // Admission only after the world command completed and
                        // all owner validation ran. Coverage intentionally unknown.
                        let charge=w.budget.reserve(Class::Frame,PRESENT_CEILING).ok();
                        if let Some(charge)=charge{
                            if let Some(raw)=NonNull::new(unsafe{platinum_game_gpu_preview_start(target.raw.as_ptr(),f.raw.as_ptr(),f.aspect)}){
                                w.preview=std::array::from_fn(|i|f.groups[i].as_ref().map(PreviewKeys::from_group));w.preview_ticket=Some(f.ticket);
                                w.present=Some(GpuPresent{raw,target:Some(target),ticket:f.ticket,trim:false,charge:Some(charge)});
                                w.gpu_present_submitted+=1;w.flight=None;w.report();return;
                            }
                        }
                        w.gpu_present_failed+=1;
                    }else if !f.resident&&!f.gpu_only&&!f.revoked&&covered>0&&crate::ios_platform::platinum_preview_enabled(){
                        if unsafe{platinum_game_preview_show(target.raw.as_ptr(),f.raw.as_ptr(),f.aspect)}!=0{
                            w.preview=std::array::from_fn(|i|f.groups[i].as_ref().map(PreviewKeys::from_group));w.preview_ticket=Some(f.ticket);w.preview_shown+=1;
                        }else{w.preview_failed+=1;}
                    }
                    w.target=Some(target);
                }else{w.trims+=1;}
            }
            let report=!f.resident||status!=2||f.revoked||w.resident_accepted%10==0;
            w.flight=None;if report{w.report();}
        }
    }});
}
pub(crate) fn world_finish(r:&Runtime){
    WORLD.with(|slot|{
        let mut slot=slot.borrow_mut();let Some(w)=slot.as_mut()else{return;};
        w.collecting=false;
        let Some(t)=w.ticket.take()else{w.clear_pending();return;};
        if w.blocked||w.flight.is_some()||w.present.is_some()||!r.accepts(t){w.clear_pending();return;}
        let mut remove=[false;WORLD_GROUPS];
        for (i,g) in w.pending.iter().enumerate(){
            let Some(g)=g else{continue;};
            if g.scope!="terrain_lod"||g.source.is_none()||g.native.instances!=1{continue;}
            remove[i]=w.pending.iter().flatten().any(|h|h.scope=="folded_terrain"&&h.source==g.source&&h.native.instances==1&&h.matrices[0]==g.matrices[0]);
        }
        for (p,remove) in w.pending.iter_mut().zip(remove){if remove{*p=None;w.overlap+=1;}}
        let count=w.pending.iter().flatten().count();if count==0{return;}
        if !w.resident&&crate::ios_platform::platinum_phase4_live_enabled()&&w.phase4_draw_failed<3{
            if phase4_submit(w,r,t){return;}
        }
        // Bounded 2 KiB stack array replaces per-pass heap allocation.
        let mut native=[EMPTY_NATIVE_GROUP;WORLD_GROUPS];let mut encoded=0usize;
        let mut first=None;let mut mixed=false;
        for kind in [0u32,1,3,2]{for g in w.pending.iter().flatten().filter(|g|g.native.material==kind){
            mixed|=first.is_some_and(|s|s!=g.scope);first=Some(g.scope);
            let mut n=g.native;n.rows=g.matrices.as_ptr().cast();native[encoded]=n;encoded+=1;
        }}
        if encoded!=count{w.clear_pending();w.failed+=1;return;}
        let reused=w.target.is_some();
        if w.resident&&!reused{w.clear_pending();return;}
        let target=match w.target.take(){Some(t)=>t,None=>{let Some(t)=Target::new(&w.budget)else{w.clear_pending();w.failed+=1;w.report();return;};w.allocations+=1;t}};
        // Intermediate resident draws are completion-only, not pixel parity samples.
        let gpu_only=w.resident||(crate::ios_platform::platinum_gpu_preview_enabled()&&w.gpu_present_failed<3);
        let raw=unsafe{if gpu_only{platinum_game_draw_gpu_only(target.raw.as_ptr(),native.as_ptr(),encoded)}else{platinum_game_draw(target.raw.as_ptr(),native.as_ptr(),encoded)}};
        let Some(raw)=NonNull::new(raw)else{w.clear_pending();w.failed+=1;w.trims+=1;w.report();return;};
        if reused{w.reuses+=1;}if mixed{w.mixed+=1;}
        w.submitted+=1;w.groups+=count as u64;if gpu_only{w.gpu_only_submitted+=1;}if w.resident{w.resident_submitted+=1;}
        for g in w.pending.iter().flatten(){let n=&mut w.scope_submitted[world_scope_index(g.scope)];*n=n.saturating_add(1);}
        if !w.resident{
            let valid_view=w.phase4_view.as_ref().is_some_and(ViewUniform::valid);
            if valid_view{w.phase4_views+=1;}
            if let Some(l)=w.phase4_lights.as_ref(){crate::ios_platform::append_diagnostics(format!("Platinum phase4 light source directional={} local={} shadow_required={} ambient_present={} display_model={} rejected={} overflow={} unsupported={} visits={} visit_limit={} complete_source={} exposure={:?} meaning=source_metadata_not_cluster_or_shading_parity\n",l.directional_count,l.local_count,l.shadow_required(),l.ambient.is_some(),l.display_model,l.rejected,l.overflow,l.unsupported,l.visits,l.visit_limit,l.complete_source(),l.exposure));}
            for g in w.pending.iter().flatten().filter(|g|g.scope=="objects"){
                if let Some(m)=g.phase4_material.filter(|m|m.valid()){w.phase4_materials+=1;w.phase4_requirements|=m.flags[1];if m.basic_color_supported(){w.phase4_basic+=1;}}
                if let Some((n,_))=&g.pins.phase4_normal{crate::ios_platform::append_diagnostics(format!("Platinum phase4 normal pin key={} xy={} alpha_mask={} meaning=lease_only\n",n.key.key,n.xy,n.mask));}
                for instance in &g.rigid[..g.native.instances]{
                    if valid_view&&instance.as_ref().is_some_and(RigidUniform::valid){w.phase4_instances+=1;}else{w.phase4_rejected+=1;}
                }
            }
        }
        let groups=std::mem::replace(&mut w.pending,std::array::from_fn(|_|None));
        w.flight=Some(WorldFlight{raw,ticket:t,aspect:w.aspect,resident:w.resident,gpu_only,phase4_view:w.phase4_view.take(),phase4_lights:w.phase4_lights.take(),phase4_revoked:false,phase4_encoded:false,phase4_lit:false,phase4_normal_draws:0,groups,target:Some(target),revoked:false,trim:false});if !w.resident{w.report();}
    });
}

// Exclusively replace the sampled diagnostic command, never the game frame.
// Ineligible groups are not rendered as guesses. On no admission/failure
// the established Phase3 diagnostic remains available.
fn phase4_submit(w:&mut WorldPass,r:&Runtime,t:WorkTicket)->bool{
    if !r.accepts(t){return false;}
    let Some(view)=w.phase4_view.filter(ViewUniform::valid)else{w.phase4_draw_skipped+=1;return false;};
    let ready=*w.phase4_library_ready.get_or_insert_with(phase4_prepare);
    if !ready{w.phase4_draw_skipped+=1;return false;}
    let mut native=[EMPTY_PHASE4;WORLD_GROUPS];let mut rigid=[[EMPTY_RIGID;8];WORLD_GROUPS];
    let mut selected=[false;WORLD_GROUPS];let mut count=0usize;let mut normal_draws=0usize;
    for (i,g) in w.pending.iter().enumerate(){
        let Some(g)=g else{continue;};if g.scope!="objects"||g.native.material!=1||g.native.instances==0||g.native.instances>8{continue;}
        let Some(m)=g.phase4_material.filter(MaterialUniform::valid)else{continue;};
        let Some(diffuse_sampler)=g.phase4_sampler else{continue;};
        let normal=match m.flags[1]{
            0=>None,
            pm::NORMAL_MAP=>{let Some((n,p))=&g.pins.phase4_normal else{continue;};if n.sampler.is_none(){continue;}Some((n,p))},
            _=>continue,
        };
        if (m.flags[0]&pm::DIFFUSE!=0)!=g.pins.texture.is_some()||!g.rigid[..g.native.instances].iter().all(|v|v.as_ref().is_some_and(RigidUniform::valid)){continue;}
        for (dst,src) in rigid[count].iter_mut().zip(g.rigid.iter().flatten()){*dst=*src;}
        native[count]=NativePhase4Group{mesh:g.pins._mesh.resource().raw.as_ptr(),diffuse:g.pins._texture.as_ref().map_or(std::ptr::null_mut(),|p|p.resource().raw.as_ptr()),
            normal:normal.map_or(std::ptr::null_mut(),|(_,p)|p.resource().raw.as_ptr()),rigid:std::ptr::null(),instances:g.native.instances,index_offset:g.native.index_offset,index_count:g.native.index_count,
            wide:u32::from(g.native.wide!=0),xy:u32::from(normal.is_some_and(|(n,_)|n.xy)),material:m,diffuse_sampler,normal_sampler:normal.and_then(|(n,_)|n.sampler).unwrap_or(0),specular_mask:u32::from(normal.is_some_and(|(n,_)|n.mask)),specular_allowed:u32::from(m.flags[0]&(pm::UNLIT|pm::DOUBLE_SIDED|pm::SHADE_LIGHT)==0&&m.parameters[2]==0.&&m.parameters[1]<=1.&&m.parameters[3]<=1.)};
        selected[i]=true;count+=1;normal_draws+=usize::from(normal.is_some());
    }
    if count==0{w.phase4_draw_skipped+=1;return false;}
    for i in 0..count{native[i].rigid=rigid[i].as_ptr();}
    let reused=w.target.is_some();
    let Some(target)=w.target.take().or_else(||Target::new(&w.budget))else{w.phase4_draw_failed+=1;return false;};
    if !reused{w.allocations+=1;}
    let lighting=if unsafe{platinum_game_phase4_lighting_ready()}!=0{w.phase4_lights.as_ref().and_then(|l|l.diffuse_packet())}else{None};
    let specular_groups=if unsafe{platinum_game_phase4_specular_ready()}!=0&&lighting.as_ref().is_some_and(|p|p.header.counts[0]>0&&p.lights[..p.header.counts[0]as usize].iter().all(|l|l.direction_kind[3]==0.)){native[..count].iter().filter(|g|g.specular_allowed!=0).count()}else{0};
    let lighting_ptr=lighting.as_ref().map_or(std::ptr::null(),|p|p as *const _);
    let raw=unsafe{platinum_game_phase4_draw(target.raw.as_ptr(),&view,native.as_ptr(),count,lighting_ptr)};
    let Some(raw)=NonNull::new(raw)else{w.phase4_draw_failed+=1;w.target=Some(target);return false;};
    if reused{w.reuses+=1;}
    // Only actual encoded groups retain pins and participate in revocation.
    for (g,keep) in w.pending.iter_mut().zip(selected){if !keep{*g=None;}}
    let groups=std::mem::replace(&mut w.pending,std::array::from_fn(|_|None));
    w.phase4_draw_submitted+=1;w.submitted+=1;
    if let Some(p)=&lighting{w.phase4_lit_submitted+=1;crate::ios_platform::append_diagnostics(format!("Platinum phase4 lighting mode=live_diffuse lights={} exposure={} specular_groups={} shadows=false target=RGBA8\n",p.header.counts[0],p.header.ambient_exposure[3],specular_groups));}else{w.phase4_lit_unavailable+=1;} 
    w.flight=Some(WorldFlight{raw,ticket:t,aspect:w.aspect,resident:false,gpu_only:false,phase4_view:Some(view),phase4_lights:w.phase4_lights.take(),phase4_revoked:false,phase4_encoded:true,phase4_lit:lighting.is_some(),phase4_normal_draws:normal_draws,groups,target:Some(target),revoked:false,trim:false});
    w.phase4_view=None;w.report();true
}
