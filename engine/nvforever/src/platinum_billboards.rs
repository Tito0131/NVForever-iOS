//! Native distant tree diagnostic. Capture actual authored cards before Bevy extraction.
//! Only fully visible, unfaded, translation-only distant cards. Legacy rendering unchanged.
use bevy::{prelude::*,asset::{AssetEvent,AssetId},ecs::message::{MessageCursor,Messages},mesh::{PrimitiveTopology,Indices,VertexAttributeValues},camera::visibility::VisibilityRange};
use crate::{tree::BillboardMaterial,platinum_game_metal::{Uploads,DrawGroup,TEXTURE_DOMAIN}};
use platinum_runtime::{Runtime,memory::{Budget,Limits,CLASS_COUNT},scene::{AssetKey,legacy,spatial},world_asset::{self,BillboardMesh},world_texture::PreparedTexture,world_draw::FrameView,streaming::{Credits,PublicationBatch}};
use nvf_assets::texture::TextureUsage;
use std::{cell::RefCell,sync::{Mutex,atomic::{AtomicBool,AtomicU64,Ordering}}};
type BoardBatch=PublicationBatch<AssetId<Mesh>,AssetId<BillboardMaterial>,64>;
static HANDOFF:Mutex<BoardBatch>=Mutex::new(BoardBatch::new());
static HANDOFF_ENABLED:AtomicBool=AtomicBool::new(false);
static HANDOFF_DROPS:AtomicU64=AtomicU64::new(0);
const LIMIT:usize=1024*1024;
const EVENTS:usize=32768;
const SLOTS:usize=2;
#[derive(Component)]
pub(crate) struct DistantBoard;
pub(crate) type BoardQuery<'w,'s>=Query<'w,'s,(&'static Mesh3d,&'static MeshMaterial3d<BillboardMaterial>,&'static GlobalTransform,&'static InheritedVisibility,&'static VisibilityRange),With<DistantBoard>>;
struct Entry{
    id:AssetId<Mesh>,material:AssetId<BillboardMaterial>,image:AssetId<Image>,mesh:BillboardMesh,tex:Option<PreparedTexture>,
    key:AssetKey,texture:AssetKey,added:bool,selected:bool,replaceable:bool,material_added:bool,image_added:bool,dependency_wait:u8,
}
struct Store{
    entries:Vec<Entry>,budget:Budget,uploads:Uploads,mesh_cursor:MessageCursor<AssetEvent<Mesh>>,image_cursor:MessageCursor<AssetEvent<Image>>,mat_cursor:MessageCursor<AssetEvent<BillboardMaterial>>,
    credits:Credits,serial:u64,attempts:u64,packed:u64,excluded:u64,evicted:u64,gaps:u64,stopped:bool,handoff_packed:u64,
}
thread_local!{static STORE:RefCell<Option<Store>>=const{RefCell::new(None)};}
pub(crate) fn install(){
    let n=5*1024*1024;let Ok(budget)=Budget::new(Limits{total:n,classes:[n;CLASS_COUNT]})else{return;};
    let Some(uploads)=Uploads::new("distant_billboards")else{return;};
    let mut entries=Vec::new();if entries.try_reserve_exact(SLOTS).is_err(){return;}
    STORE.with(|s|*s.borrow_mut()=Some(Store{entries,budget,uploads,mesh_cursor:MessageCursor::default(),image_cursor:MessageCursor::default(),mat_cursor:MessageCursor::default(),credits:Credits::new(8),serial:0,attempts:0,packed:0,excluded:0,evicted:0,gaps:0,stopped:false,handoff_packed:0}));
    HANDOFF_ENABLED.store(true,Ordering::Release);
}
fn capture(b:&Budget,id:AssetId<Mesh>,mesh:&Mesh,mid:AssetId<BillboardMaterial>,mat:&BillboardMaterial,images:&Assets<Image>,serial:u64)->Option<Entry>{
    if mesh.primitive_topology()!=PrimitiveTopology::TriangleList||mesh.try_attributes().is_err(){return None;}
    let (Some(VertexAttributeValues::Float32x3(pos)),Some(VertexAttributeValues::Float32x2(uv)),Some(VertexAttributeValues::Float32x2(corner)))=(
        mesh.try_attribute_option(Mesh::ATTRIBUTE_POSITION).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_UV_0).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_UV_1).ok().flatten())else{return None;};
    let raw=mesh.try_indices_option().ok().flatten()?;
    let widened;
    let idx:&[u32]=match raw{
        Indices::U32(v)=>v,
        Indices::U16(v)=>{let mut scratch=platinum_runtime::memory::typed::Scratch::new(b,platinum_runtime::memory::Class::Streaming,v.len(),0u32).ok()?;for(d,&i)in scratch.write().iter_mut().zip(v){*d=u32::from(i);}widened=scratch;widened.read()}
    };
    if mat.base.alpha_mode!=AlphaMode::Mask(0.5)||mat.base.cull_mode.is_some()||mat.base.base_color!=Color::WHITE{return None;}
    let image=mat.base.base_color_texture.as_ref()?.id();
    let key=AssetKey{key:serial,revision:1};let texture=AssetKey{key:TEXTURE_DOMAIN|serial,revision:1};
    let mesh=world_asset::prepare_billboard(b,key,pos,uv,corner,idx,LIMIT).ok()?;
    let tex=images.get(image).and_then(|im|crate::platinum_published_assets::prepare_image(b,texture,im,TextureUsage::Color));
    Some(Entry{id,material:mid,image,mesh,tex,key,texture,added:false,selected:false,replaceable:false,material_added:false,image_added:false,dependency_wait:0})
}
impl Store{
    fn capture(&mut self,id:AssetId<Mesh>,mesh:&Mesh,mid:AssetId<BillboardMaterial>,mat:&BillboardMaterial,images:&Assets<Image>,added:bool)->bool{
        if self.stopped||self.entries.iter().any(|e|e.id==id){return false;}
        let victim=if self.entries.len()>=SLOTS{self.entries.iter().position(|e|e.replaceable&&e.added)}else{None};
        if self.entries.len()>=SLOTS&&victim.is_none(){return false;}
        if !self.credits.take()||self.serial>=TEXTURE_DOMAIN-1{return false;}
        self.serial+=1;self.attempts+=1;
        let Some(mut entry)=capture(&self.budget,id,mesh,mid,mat,images,self.serial)else{self.excluded+=1;return false;};
        // Owner handoff follows all relevant event drains.
        if added{entry.added=true;entry.material_added=true;entry.image_added=true;}
        if let Some(i)=victim{let old=self.entries.swap_remove(i);self.uploads.invalidate(old.key);self.uploads.invalidate(old.texture);self.evicted+=1;}
        self.entries.push(entry);self.packed+=1;true
    }
}
pub(crate) fn published(id:AssetId<Mesh>,meshes:&Assets<Mesh>,mid:AssetId<BillboardMaterial>,materials:&Assets<BillboardMaterial>,images:&Assets<Image>){
    STORE.with(|slot|{
        let Ok(mut state)=slot.try_borrow_mut()else{return;};
        let Some(s)=state.as_mut()else{
            if HANDOFF_ENABLED.load(Ordering::Acquire)&&!HANDOFF.try_lock().is_ok_and(|mut q|q.push(id,mid)){HANDOFF_DROPS.fetch_add(1,Ordering::Relaxed);}
            return;
        };
        if let Some((mesh,mat))=meshes.get(id).zip(materials.get(mid)){s.capture(id,mesh,mid,mat,images,false);}
    });
}
pub(crate) fn reset(){
    STORE.with(|slot|{if let Some(s)=slot.borrow_mut().as_mut(){for e in &mut s.entries{e.selected=false;e.replaceable=e.added;}s.uploads.reset();s.credits.refill(8);}});
}
fn event<A:Asset>(e:&AssetEvent<A>)->(AssetId<A>,bool){
    match *e{AssetEvent::Added{id}=>(id,true),AssetEvent::Modified{id}|AssetEvent::LoadedWithDependencies{id}|AssetEvent::Removed{id}|AssetEvent::Unused{id}=>(id,false)}
}
pub(crate) fn events(r:&Runtime,meshes:&Messages<AssetEvent<Mesh>>,images:&Messages<AssetEvent<Image>>,mats:Option<&Messages<AssetEvent<BillboardMaterial>>>,live_meshes:&Assets<Mesh>,live_images:&Assets<Image>,live_mats:Option<&Assets<BillboardMaterial>>){
    STORE.with(|slot|{
        let mut state=slot.borrow_mut();let Some(s)=state.as_mut()else{return;};
        let mut handoff=HANDOFF.try_lock().map(|mut q|std::mem::replace(&mut *q,BoardBatch::new())).unwrap_or_else(|_|BoardBatch::new());
        let Some(mats)=mats else{s.entries.clear();s.uploads.reset();s.uploads.poll(r,|_|false);return;};
        if !s.stopped{
            if s.mesh_cursor.missed_messages(meshes)!=0||s.image_cursor.missed_messages(images)!=0||s.mat_cursor.missed_messages(mats)!=0||s.mesh_cursor.len(meshes)>EVENTS||s.image_cursor.len(images)>EVENTS||s.mat_cursor.len(mats)>EVENTS{
                s.entries.clear();s.uploads.reset();s.stopped=true;s.gaps+=1;HANDOFF_ENABLED.store(false,Ordering::Release);
            }else{
                let has_handoff=!handoff.is_empty();
                let entries=&mut s.entries;let uploads=&mut s.uploads;
                // Added for the fresh mesh is expected; dependencies may already exist.
                for e in s.mesh_cursor.read(meshes){
                    let (id,added)=event(e);if has_handoff{handoff.event(id,added);}
                    entries.retain_mut(|x|{if x.id!=id{return true;}if added&&!x.added{x.added=true;return true;}uploads.invalidate(x.key);uploads.invalidate(x.texture);false});
                }
                for e in s.image_cursor.read(images){
                    let (id,added)=event(e);
                    entries.retain_mut(|x|{if x.image!=id{return true;}if added&&!x.image_added{x.image_added=true;return true;}uploads.invalidate(x.key);uploads.invalidate(x.texture);false});
                }
                for e in s.mat_cursor.read(mats){
                    let (id,added)=event(e);
                    entries.retain_mut(|x|{if x.material!=id{return true;}if added&&!x.material_added{x.material_added=true;return true;}uploads.invalidate(x.key);uploads.invalidate(x.texture);false});
                }
            }
            s.mesh_cursor.clear(meshes);s.image_cursor.clear(images);s.mat_cursor.clear(mats);
            if !s.stopped{if let Some(mats)=live_mats{for (id,mid) in handoff.accepted(){
                if let Some((mesh,mat))=live_meshes.get(id).zip(mats.get(mid)){if s.capture(id,mesh,mid,mat,live_images,true){s.handoff_packed+=1;}}
            }}}
        }
        let entries=&s.entries;s.uploads.poll(r,|k|entries.iter().any(|e|e.selected&&(e.key==k||e.texture==k)));
    });
}
pub(crate) fn sample(r:&Runtime,view:&FrameView,boards:&BoardQuery,meshes:&Assets<Mesh>,images:&Assets<Image>,resident:bool){
    let camera=view.camera();
    STORE.with(|slot|{
        let mut state=slot.borrow_mut();let Some(s)=state.as_mut()else{return;};
        if s.stopped{return;}
        let Some(ticket)=r.admit_work()else{return;};
        if !resident{if !s.uploads.allow_sample(){s.credits.refill(0);return;}s.credits.refill(2);}
        let frustum=view;
        let uploads=&mut s.uploads;if !resident{s.entries.retain(|e|{if meshes.get(e.id).is_some(){true}else{uploads.invalidate(e.key);uploads.invalidate(e.texture);false}});}
        let mut selected=None;let mut nearest=f64::INFINITY;let mut pending=None;let mut pending_nearest=f64::INFINITY;let mut observed=0usize;let mut unmatched=0usize;let mut outside=0usize;let mut pending_textures=0usize;let mut fade_excluded=0usize;let mut transform_excluded=0usize;let mut overflow=false;
        let full=crate::fade::complement(0);
        for (i,(mesh,mat,transform,visible,range)) in boards.iter().enumerate(){
            if i==EVENTS{overflow=true;break;}observed+=1;
            if !visible.get(){continue;}
            if range.start_margin!=full.start_margin||range.end_margin!=full.end_margin||range.use_aabb!=full.use_aabb{fade_excluded+=1;continue;}
            let Some((j,e))=s.entries.iter().enumerate().find(|(_,e)|e.added&&(!resident||e.selected)&&e.id==mesh.0.id()&&e.material==mat.0.id()&&meshes.get(e.id).is_some())else{unmatched+=1;continue;};
            let a=transform.affine();let Ok(affine)=legacy::game_affine([a.matrix3.x_axis.to_array(),a.matrix3.y_axis.to_array(),a.matrix3.z_axis.to_array(),a.translation.to_array()])else{continue;};
            // Cards are local game-space z-up under the world root. Reject other
            // transforms rather than guess the camera's inverse.
            if (0..3).any(|i|(0..3).any(|j|(affine.rows[i][j]-if i==j{1.}else{0.}).abs()>0.0001)){transform_excluded+=1;continue;}
            let Ok(bounds)=spatial::transform_bounds(affine,e.mesh.layout().bounds)else{continue;};
            if !frustum.intersects(bounds){outside+=1;continue;}
            let Some(matrix)=view.clip_rows(affine)else{continue;};
            let local=std::array::from_fn(|i|(f64::from(camera.position[i])-f64::from(affine.rows[i][3]))as f32);
            if !local.iter().all(|v|v.is_finite()){continue;}
            let d=(0..3).map(|i|{let x=f64::from(camera.position[i]);let v=(f64::from(bounds.min[i])-x).max(x-f64::from(bounds.max[i])).max(0.);v*v}).sum::<f64>();
            if e.tex.is_some(){if d<nearest{nearest=d;selected=Some((j,matrix,local));}}
            else if d<pending_nearest{pending_nearest=d;pending=Some((j,matrix,local));}
        }
        if overflow{if !resident{for e in &mut s.entries{e.selected=false;e.replaceable=false;}s.uploads.reset();}return;}
        if !resident{if let Some((j,matrix,local))=pending{
            let e=&mut s.entries[j];
            e.tex=images.get(e.image).and_then(|im|crate::platinum_published_assets::prepare_color_dependency(&s.budget,e.texture,e.image,im));
            if e.tex.is_some(){
                e.dependency_wait=0;
                if pending_nearest<nearest{selected=Some((j,matrix,local));}
            }else{
                e.dependency_wait=e.dependency_wait.saturating_add(1);pending_textures+=1;
                if e.dependency_wait>=8{
                    // Preserve the complete fallback's index after swap_remove.
                    let last=s.entries.len()-1;
                    let e=s.entries.swap_remove(j);s.uploads.invalidate(e.key);s.uploads.invalidate(e.texture);
                    if let Some((k,_,_))=&mut selected{if *k==last{*k=j;}}
                }
            }
        }}
        let mut wanted=[AssetKey{key:0,revision:0};2];let mut n=0;
        if !resident{for (j,e) in s.entries.iter_mut().enumerate(){
            let live=selected.as_ref().is_some_and(|v|v.0==j);
            if e.selected&&!live{s.uploads.invalidate(e.key);s.uploads.invalidate(e.texture);}
            e.selected=live;e.replaceable=e.added&&!live;
            if live&&e.tex.is_some(){wanted=[e.key,e.texture];n=2;}
        }
        s.uploads.prefer(ticket,&wanted[..n]);}
        if let Some((j,matrix,local))=selected{
            let e=&s.entries[j];if let Some(tex)=e.tex.as_ref(){
            if !resident{s.uploads.mesh(r,ticket,e.key,e.mesh.bytes());s.uploads.texture(r,ticket,e.texture,tex);}
            if s.uploads.ready(r,ticket,e.key)&&s.uploads.ready(r,ticket,e.texture){
                let mut matrices=[[[0.;4];4];8];matrices[0]=matrix;
                let groups=[DrawGroup{key:e.key,texture:Some(e.texture),material:Some(([1.;4],0.5)),layers:[None;6],layer_count:0,billboard_camera:Some(local),source_mesh:None,layout:e.mesh.layout(),matrices,rigid:[None;8],phase4_material:None,phase4_normal:None,phase4_sampler:None,count:1}];
                if resident{s.uploads.draw_resident(r,ticket,&groups);}else{s.uploads.draw(r,ticket,&groups);}
            }
            }
        }
        if resident{return;}
        crate::ios_platform::append_diagnostics(format!("Platinum billboard publication handoff packed={} dropped={}\n",s.handoff_packed,HANDOFF_DROPS.load(Ordering::Relaxed)));
        crate::ios_platform::append_diagnostics(format!("Platinum distant billboards observed={observed} fade_excluded={fade_excluded} transform_excluded={transform_excluded} unmatched={unmatched} outside_frustum={outside} pending_textures={pending_textures} selected={} attempts={} packed={} excluded={} evicted={} gaps={} cpu_bytes={} cpu_peak={} {} legacy_renderer=true\n",usize::from(selected.is_some()),s.attempts,s.packed,s.excluded,s.evicted,s.gaps,s.budget.snapshot().current,s.budget.snapshot().peak,s.uploads.report()));
    });
}
