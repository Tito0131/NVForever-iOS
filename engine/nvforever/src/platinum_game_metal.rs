//! Owner-thread direct Metal mesh uploads. The C shim copies the borrowed
//! input before returning, retains itself through real command completion.
use platinum_runtime::{Runtime,WorkTicket,gpu_residency::{self,Residency,UploadToken},memory::{Budget,Limits,CLASS_COUNT},scene::AssetKey};
use std::{ffi::c_void,ptr::NonNull,marker::PhantomData,rc::Rc};
const CEILING:usize=4*1024*1024;
const SLOTS:usize=3;
const MAX_PENDING:usize=2;
pub(crate) const TEXTURE_DOMAIN:u64=1<<63;
#[repr(C)]
#[derive(Clone,Copy,Default)]
struct Mip{width:u32,height:u32,offset:usize,row:usize,bytes:usize}
use platinum_runtime::world_texture::{PreparedTexture,Format};
unsafe extern "C"{
    fn platinum_game_mesh_allocate(data:*const u8,len:usize,actual:*mut usize)->*mut c_void;
    fn platinum_game_texture_allocate(data:*const u8,len:usize,mips:*const Mip,count:usize,srgb:i32,actual:*mut usize)->*mut c_void;
    fn platinum_game_upload_start(handle:*mut c_void)->i32;
    fn platinum_game_upload_status(handle:*mut c_void)->i32;
    fn platinum_game_upload_release(handle:*mut c_void);
}
struct Resource{raw:NonNull<c_void>,_owner:PhantomData<Rc<()>>}
impl Resource{
    fn new(bytes:&[u8])->Result<(Self,usize),gpu_residency::Error>{
        let mut actual=0;let raw=unsafe{platinum_game_mesh_allocate(bytes.as_ptr(),bytes.len(),&mut actual)};
        Ok((Self{raw:NonNull::new(raw).ok_or(gpu_residency::Error::Allocation)?,_owner:PhantomData},actual))
    }
    fn texture(t:&PreparedTexture)->Result<(Self,usize),gpu_residency::Error>{
        let srgb=match t.layout().desc.format{Format::Rgba8=>0,Format::Rgba8Srgb=>1,_=>return Err(gpu_residency::Error::Invalid)};
        let mut mips=[Mip::default();15];
        for (dst,src) in mips.iter_mut().zip(t.layout().mips()){
            *dst=Mip{width:src.width,height:src.height,offset:src.offset,row:src.row_bytes,bytes:src.bytes};
        }
        let mut actual=0;let raw=unsafe{platinum_game_texture_allocate(t.bytes().as_ptr(),t.bytes().len(),mips.as_ptr(),t.layout().mips().len(),srgb,&mut actual)};
        Ok((Self{raw:NonNull::new(raw).ok_or(gpu_residency::Error::Allocation)?,_owner:PhantomData},actual))
    }
    fn start(&self)->bool{unsafe{platinum_game_upload_start(self.raw.as_ptr())!=0}}
    fn status(&self)->i32{unsafe{platinum_game_upload_status(self.raw.as_ptr())}}
}
impl Drop for Resource{fn drop(&mut self){unsafe{platinum_game_upload_release(self.raw.as_ptr())}}}
#[derive(Clone,Copy)]
struct Pending{token:UploadToken,key:AssetKey}
pub(crate) struct Uploads{
    table:Residency<Resource>,pending:Vec<Pending>,budget:Budget,
    submitted:u64,verified:u64,failed:u64,revoked:u64,denied:u64,texture_submitted:u64,texture_verified:u64,
}
impl Uploads{
    pub(crate) fn new()->Option<Self>{
        let n=13*1024*1024;let budget=Budget::new(Limits{total:n,classes:[n;CLASS_COUNT]}).ok()?;
        let table=Residency::new(&budget,SLOTS).ok()?;let mut pending=Vec::new();pending.try_reserve_exact(MAX_PENDING).ok()?;
        Some(Self{table,pending,budget,submitted:0,verified:0,failed:0,revoked:0,denied:0,texture_submitted:0,texture_verified:0})
    }
    pub(crate) fn reset(&mut self){self.table.trim_all();while self.table.collect_one(){}}
    pub(crate) fn invalidate(&mut self,key:AssetKey){self.table.invalidate_asset(key.key);while self.table.collect_one(){}}
    pub(crate) fn poll(&mut self,r:&Runtime,mut current:impl FnMut(AssetKey)->bool){
        self.table.invalidate_stale(r);let mut i=0;
        while i<self.pending.len(){
            let p=self.pending[i];let status=self.table.completion_resource(p.token).map_or(-1,Resource::status);
            if status==1{i+=1;continue;}
            self.pending.swap_remove(i);let ok=status==2;
            if ok{self.verified+=1;if p.key.key>=TEXTURE_DOMAIN{self.texture_verified+=1;}}else{self.failed+=1;}
            if self.table.complete(r,p.token,current(p.key).then_some(p.key),ok)!=Ok(true){self.revoked+=1;}
        }
        while self.table.collect_one(){}
    }
    pub(crate) fn mesh(&mut self,r:&Runtime,t:WorkTicket,key:AssetKey,bytes:&[u8]){
        if key.key<TEXTURE_DOMAIN{self.admit(r,t,key,||Resource::new(bytes));}
    }
    pub(crate) fn texture(&mut self,r:&Runtime,t:WorkTicket,key:AssetKey,texture:&PreparedTexture){
        if key.key>=TEXTURE_DOMAIN{self.admit(r,t,key,||Resource::texture(texture));}
    }
    fn admit(&mut self,r:&Runtime,t:WorkTicket,key:AssetKey,make:impl FnOnce()->Result<(Resource,usize),gpu_residency::Error>){
        if self.pending.len()>=MAX_PENDING||self.table.stats().occupied>=SLOTS{return;}
        match self.table.begin(r,t,key,CEILING,make){
            Ok(token)=>{
                if self.table.uploading(token).is_some_and(Resource::start){self.pending.push(Pending{token,key});self.submitted+=1;if key.key>=TEXTURE_DOMAIN{self.texture_submitted+=1;}}
                else{self.failed+=1;let _=self.table.complete(r,token,None,false);while self.table.collect_one(){}}
            }
            Err(gpu_residency::Error::Duplicate)=>{},
            Err(_)=>self.denied+=1,
        }
    }
    pub(crate) fn report(&self)->String{
        let s=self.table.stats();format!("gpu_submitted={} gpu_verified={} gpu_failed={} gpu_revoked={} gpu_denied={} gpu_ready={} gpu_pending={} gpu_retiring={} gpu_charged={} gpu_peak={} gpu_texture_submitted={} gpu_texture_verified={}",self.submitted,self.verified,self.failed,self.revoked,self.denied,s.ready,s.pending,s.retiring,s.charged_bytes,self.budget.snapshot().peak,self.texture_submitted,self.texture_verified)
    }
}
