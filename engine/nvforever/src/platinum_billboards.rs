//! Native distant tree diagnostic. Capture actual authored cards before Bevy extraction.
//! Only fully visible, unfaded, translation-only distant cards. Legacy rendering unchanged.
use bevy::{prelude::*,asset::{AssetEvent,AssetId},ecs::message::{MessageCursor,Messages},mesh::{PrimitiveTopology,Indices,VertexAttributeValues},camera::visibility::VisibilityRange};
use crate::{tree::BillboardMaterial,platinum_game_metal::{Uploads,DrawGroup,TEXTURE_DOMAIN}};
use platinum_runtime::{Runtime,memory::{Budget,Limits,CLASS_COUNT},scene::{AssetKey,legacy,spatial},world_asset::{self,BillboardMesh},world_texture::PreparedTexture,world_draw::FrameView,streaming::Credits};
use nvf_assets::texture::TextureUsage;
use std::cell::RefCell;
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
    credits:Credits,serial:u64,attempts:u64,packed:u64,excluded:u64,evicted:u64,gaps:u64,stopped:bool,
}
thread_local!{static STORE:RefCell<Option<Store>>=const{RefCell::new(None)};}
pub(crate) fn install(){
    let n=5*1024*1024;let Ok(budget)=Budget::new(Limits{total:n,classes:[n;CLASS_COUNT]})else{return;};
    let Some(uploads)=Uploads::new("distant_billboards")else{return;};
    let mut entries=Vec::new();if entries.try_reserve_exact(SLOTS).is_err(){return;}
    STORE.with(|s|*s.borrow_mut()=Some(Store{entries,budget,uploads,mesh_cursor:MessageCursor::default(),image_cursor:MessageCursor::default(),mat_cursor:MessageCursor::default(),credits:Credits::new(8),serial:0,attempts:0,packed:0,excluded:0,evicted:0,gaps:0,stopped:false}));
}
fn capture(b:&Budget,id:AssetId<Mesh>,mesh:&Mesh,mid:AssetId<BillboardMaterial>,mat:&BillboardMaterial,images:&Assets<Image>,serial:u64)->Option<Entry>{
    if mesh.primitive_topology()!=PrimitiveTopology::TriangleList||mesh.try_attributes().is_err(){return None;}
    let (Some(VertexAttributeValues::Float32x3(pos)),Some(VertexAttributeValues::Float32x2(uv)),Some(VertexAttributeValues::Float32x2(corner)))=(
        mesh.try_attribute_option(Mesh::ATTRIBUTE_POSITION).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_UV_0).ok().flatten(),mesh.try_attribute_option(Mesh::ATTRIBUTE_UV_1).ok().flatten())else{return None;};
    let Indices::U32(idx)=mesh.try_indices_option().ok().flatten()?else{return None;};
    if mat.base.alpha_mode!=AlphaMode::Mask(0.5)||mat.base.cull_mode.is_some()||mat.base.base_color!=Color::WHITE{return None;}
    let image=mat.base.base_color_texture.as_ref()?.id();
    let key=AssetKey{key:serial,revision:1};let texture=AssetKey{key:TEXTURE_DOMAIN|serial,revision:1};
    let mesh=world_asset::prepare_billboard(b,key,pos,uv,corner,idx,LIMIT).ok()?;
    let tex=images.get(image).and_then(|im|crate::platinum_published_assets::prepare_image(b,texture,im,TextureUsage::Color));
    Some(Entry{id,material:mid,image,mesh,tex,key,texture,added:false,selected:false,replaceable:false,material_added:false,image_added:false,dependency_wait:0})
}
pub(crate) fn published(id:AssetId<Mesh>,meshes:&Assets<Mesh>,mid:AssetId<BillboardMaterial>,materials:&Assets<BillboardMaterial>,images:&Assets<Image>){
    STORE.with(|slot|{
        let Ok(mut state)=slot.try_borrow_mut()else{return;};let Some(s)=state.as_mut()else{return;};
        if s.stopped||s.entries.iter().any(|e|e.id==id){return;}
        let victim=if s.entries.len()>=SLOTS{s.entries.iter().position(|e|e.replaceable)}else{None};
        if s.entries.len()>=SLOTS&&victim.is_none(){return;}
        if !s.credits.take()||s.serial>=TEXTURE_DOMAIN-1{return;}
        s.serial+=1;s.attempts+=1;
        let Some(entry)=meshes.get(id).zip(materials.get(mid)).and_then(|(mesh,mat)|capture(&s.budget,id,mesh,mid,mat,images,s.serial))else{s.excluded+=1;return;};
        if let Some(i)=victim{let old=s.entries.swap_remove(i);s.uploads.invalidate(old.key);s.uploads.invalidate(old.texture);s.evicted+=1;}
        s.entries.push(entry);s.packed+=1;
    });
}
pub(crate) fn reset(){
    STORE.with(|slot|{if let Some(s)=slot.borrow_mut().as_mut(){for e in &mut s.entries{e.selected=false;e.replaceable=e.added;}s.uploads.reset();s.credits.refill(8);}});
}
fn event<A:Asset>(e:&AssetEvent<A>)->(AssetId<A>,bool){
    match *e{AssetEvent::Added{id}=>(id,true),AssetEvent::Modified{id}|AssetEvent::LoadedWithDependencies{id}|AssetEvent::Removed{id}|AssetEvent::Unused{id}=>(id,false)}
}
pub(crate) fn events(r:&Runtime,meshes:&Messages<AssetEvent<Mesh>>,images:&Messages<AssetEvent<Image>>,mats:Option<&Messages<AssetEvent<BillboardMaterial>>>){
    STORE.with(|slot|{
        let mut state=slot.borrow_mut();let Some(s)=state.as_mut()else{return;};
        let Some(mats)=mats else{s.entries.clear();s.uploads.reset();s.uploads.poll(r,|_|false);return;};
        if !s.stopped{
            if s.mesh_cursor.missed_messages(meshes)!=0||s.image_cursor.missed_messages(images)!=0||s.mat_cursor.missed_messages(mats)!=0||s.mesh_cursor.len(meshes)>EVENTS||s.image_cursor.len(images)>EVENTS||s.mat_cursor.len(mats)>EVENTS{
                s.entries.clear();s.uploads.reset();s.stopped=true;s.gaps+=1;
            }else{
                let entries=&mut s.entries;let uploads=&mut s.uploads;
                // Added for the fresh mesh is expected; dependencies may already exist.
                for e in s.mesh_cursor.read(meshes){
                    let (id,added)=event(e);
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
        let mut selected=None;let mut nearest=f64::INFINITY;let mut observed=0usize;let mut unmatched=0usize;let mut outside=0usize;let mut pending_textures=0usize;let mut fade_excluded=0usize;let mut transform_excluded=0usize;let mut overflow=false;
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
            if d<nearest{nearest=d;selected=Some((j,matrix,local));}
        }
        if overflow{if !resident{for e in &mut s.entries{e.selected=false;e.replaceable=false;}s.uploads.reset();}return;}
        if !resident{if let Some((j,_,_))=selected{
            let e=&mut s.entries[j];
            if e.tex.is_none(){e.tex=images.get(e.image).and_then(|im|crate::platinum_published_assets::prepare_color_dependency(&s.budget,e.texture,e.image,im));}
            if e.tex.is_none(){e.dependency_wait=e.dependency_wait.saturating_add(1);pending_textures+=1;if e.dependency_wait>=8{let e=s.entries.swap_remove(j);s.uploads.invalidate(e.key);s.uploads.invalidate(e.texture);selected=None;}}else{e.dependency_wait=0;}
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
                let groups=[DrawGroup{key:e.key,texture:Some(e.texture),material:Some(([1.;4],0.5)),layers:[None;6],layer_count:0,billboard_camera:Some(local),source_mesh:None,layout:e.mesh.layout(),matrices,count:1}];
                if resident{s.uploads.draw_resident(r,ticket,&groups);}else{s.uploads.draw(r,ticket,&groups);}
            }
            }
        }
        if resident{return;}
        crate::ios_platform::append_diagnostics(format!("Platinum distant billboards observed={observed} fade_excluded={fade_excluded} transform_excluded={transform_excluded} unmatched={unmatched} outside_frustum={outside} pending_textures={pending_textures} selected={} attempts={} packed={} excluded={} evicted={} gaps={} cpu_bytes={} cpu_peak={} {} legacy_renderer=true\n",usize::from(selected.is_some()),s.attempts,s.packed,s.excluded,s.evicted,s.gaps,s.budget.snapshot().current,s.budget.snapshot().peak,s.uploads.report()));
    });
}
