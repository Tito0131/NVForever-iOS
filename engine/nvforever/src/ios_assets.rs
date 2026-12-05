//! Bounded static asset preview, using the original read-only NIF and DDS readers.
//! Bevy StandardMaterial is deliberate: isolate Metal geometry/texture presentation
//! from the desktop engine's specialized lighting and material pipelines.
use bevy::{asset::RenderAssetUsages, mesh::{Indices, PrimitiveTopology}, prelude::*};
use fnv_nif::{NifFile, Schema, Value, scene::{Decoded, SceneObject, mesh_data, scene_objects}};
use fnv_vfs::Vfs;
use std::collections::{BTreeMap, HashMap};

const LIMIT: usize = 16 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct Shape {
    pub mesh: Mesh,
    pub texture: Option<String>,
    pub alpha: Option<f32>,
    pub look:Surface,
    pub motion:Option<Motion>,
}
#[derive(Clone)]
pub(super) struct Surface{
    pub normal:Option<String>,
    pub missing_diffuse:Option<String>,
    pub morph:Option<std::sync::Arc<nvf_assets::morph::ShapeMorph>>,
    pub local_door:bool,
    pub roughness:u8,
    pub flags:u8, // bit0 decal, bit1 unlit, bit2 authored specular, bit3 blend, bit4 additive, bit5 multiply
}
impl Default for Surface{fn default()->Self{Self{normal:None,missing_diffuse:None,morph:None,local_door:false,roughness:230,flags:0}}}
#[derive(Clone)]
pub(super) struct Motion{
    track:std::sync::Arc<fnv_nif::anim::TransformTrack>,
    cycle:nvf_assets::anim_play::OwnCycle,
    bind:Transform,
    parent:Mat4,
    inv:Mat4,
}
impl Motion{
    fn delta(&self,clock:f32)->Option<Mat4>{self.at(self.cycle.time(clock))}
    pub(super) fn door_delta(&self,fraction:f32)->Option<Mat4>{self.at(self.cycle.start+(self.cycle.stop-self.cycle.start)*fraction.clamp(0.0,1.0))}
    fn at(&self,t:f32)->Option<Mat4>{
        let mut p=self.bind;
        if let Some(v)=self.track.translation.sample(t){p.translation=Vec3::from_array(v);}
        if let Some([w,x,y,z])=self.track.rotation_at(t){p.rotation=Quat::from_xyzw(x,y,z,w).normalize();}
        if let Some([v])=self.track.scale.sample(t){if v.is_finite()&&v>0.001{p.scale=Vec3::splat(v);}}
        let b=Mat4::from_quat(Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2));
        let m=b*self.parent*Mat4::from_scale_rotation_translation(p.scale,p.rotation,p.translation)*self.inv*b.inverse();
        m.is_finite().then_some(m)
    }
}
#[derive(Component)]
pub(super) struct AnimatedDraw{pub motion:Motion,pub base:Transform}
pub(super) fn animate(time:Res<Time>,mut q:Query<(&AnimatedDraw,&mut Transform),Without<super::ios_physics::DynamicDraw>>){
    let clock=time.elapsed_secs();
    for (a,mut t) in &mut q{
        if let Some(delta)=a.motion.delta(clock){
            let m=Mat4::from_scale_rotation_translation(a.base.scale,a.base.rotation,a.base.translation)*delta;
            if m.is_finite(){*t=Transform::from_matrix(m);}
        }
    }
}
#[derive(Component)]
pub(super) struct MorphDraw(pub std::sync::Arc<nvf_assets::morph::ShapeMorph>);
pub(super) fn animate_morphs(time:Res<Time>,mut last:Local<f32>,mut meshes:ResMut<Assets<Mesh>>,q:Query<(&MorphDraw,&Mesh3d,&InheritedVisibility)>){
    let now=time.elapsed_secs();
    if now-*last<1.0/30.0{return;}
    *last=now;
    let mut seen=std::collections::HashSet::new();
    for (m,h,v) in &q{
        if !v.get()||!seen.insert(h.id()){continue;}
        let weights=m.0.weights(now);
        if weights.iter().any(|x|!x.is_finite()){continue;}
        if let Some(mesh)=meshes.get_mut(h.id()).as_deref_mut(){
            let positions=m.0.positions(&weights);
            if positions.len()==mesh.count_vertices(){mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION,positions);}
        }
    }
}
fn local(o:&SceneObject)->Transform{
    let t=&o.transform;
    Transform{translation:Vec3::from_array(t.translation),rotation:Quat::from_mat3(&Mat3::from_cols_array(&t.rotation).transpose()).normalize(),scale:Vec3::splat(t.scale)}
}
fn matrix(t:Transform)->Mat4{Mat4::from_scale_rotation_translation(t.scale,t.rotation,t.translation)}
fn motion_for(chain:&[&SceneObject],root:Option<i32>,tracks:&[(String,std::sync::Arc<fnv_nif::anim::TransformTrack>,nvf_assets::anim_play::OwnCycle)])->Option<Motion>{
    // Baked mesh is in root-local space. A single authored ancestor can be
    // applied as parent * sampled * inverse(bind) * inverse(parent).
    for (i,node) in chain.iter().enumerate(){
        if Some(node.block as i32)==root{continue;}
        let Some(name)=node.name.as_deref()else{continue;};
        let Some((_,track,cycle))=tracks.iter().find(|(n,_,_)|n.eq_ignore_ascii_case(name))else{continue;};
        let bind=local(node);
        if !bind.scale.is_finite()||bind.scale.min_element()<=0.001{continue;}
        let mut parent=Mat4::IDENTITY;
        for n in chain.iter().skip(i+1){if Some(n.block as i32)!=root{parent=matrix(local(n))*parent;}}
        let inv=(parent*matrix(bind)).inverse();
        if parent.is_finite()&&inv.is_finite(){return Some(Motion{track:track.clone(),cycle:*cycle,bind,parent,inv});}
    }
    None
}
#[derive(Clone)]
pub(super) struct Preview {
    pub path: String,
    pub shapes: Vec<Shape>,
    pub textures: BTreeMap<String, Image>,
    pub triangles: usize,
    pub textured: usize,
    pub collision: Vec<fnv_collide::CollisionObject>,
}

fn chain<'a>(obj: &'a SceneObject, objects: &HashMap<usize, &'a SceneObject>) -> Option<Vec<&'a SceneObject>> {
    let mut out = vec![obj];
    let mut parent = obj.parent;
    while let Some(p) = parent {
        if out.len() >= 128 { return None; }
        let next = *objects.get(&p)?;
        out.push(next);
        parent = next.parent;
    }
    Some(out)
}

fn diffuse(dec: &Decoded, chain: &[&SceneObject]) -> Option<String> {
    for obj in chain {
        let Some(shape) = dec.blocks[obj.block].as_ref().ok() else { continue };
        let Some(props) = shape.refs("properties") else { continue };
        for &reference in props {
            let Some(prop) = dec.get(reference) else { continue };
            // Fallout's single-texture shader properties store a direct filename,
            // not a BSShaderTextureSet (flags, decals, and other cutout geometry).
            if reference>=0 && (dec.is_a(reference as usize,"BSShaderNoLightingProperty")||dec.is_a(reference as usize,"TileShaderProperty")||dec.is_a(reference as usize,"TallGrassShaderProperty")||dec.is_a(reference as usize,"SkyShaderProperty")){
                if let Some(path)=prop.text("file_name"){if !path.is_empty(){return Some(path.to_string());}}
            }
            if let Some(set) = prop.block_ref("texture_set").and_then(|r| dec.get(r)) {
                if let Some(Value::Str { text: Some(path), .. }) = set.list("textures").and_then(|l| l.first()) {
                    if !path.is_empty() { return Some(path.clone()); }
                }
            }
            if let Some(path) = prop.strukt("base_texture").and_then(|b| b.block_ref("source"))
                .and_then(|r| dec.get(r)).and_then(|s| s.text("file_name")) {
                if !path.is_empty() { return Some(path.to_string()); }
            }
        }
    }
    None
}

// Fallout texture-set slot 1 is the original tangent-space normal map.
// Legacy NiMaterialProperty supplies the original gloss exponent; translate
// it to a bounded StandardMaterial roughness rather than inventing metalness.
fn surface(dec:&Decoded,chain:&[&SceneObject])->(Option<String>,u8,u8){
    let mut normal=None;let mut roughness=None;let mut flags=0u8;
    for obj in chain{
        let Ok(shape)=&dec.blocks[obj.block]else{continue;};
        let Some(props)=shape.refs("properties")else{continue;};
        for &r in props{
            let Some(p)=dec.get(r)else{continue;};
            if r>=0&&dec.is_a(r as usize,"BSShaderProperty"){
                let f=p.int("shader_flags").unwrap_or(0) as u32;let f2=p.int("shader_flags_2").unwrap_or(0) as u32;
                if f&((1<<26)|(1<<27))!=0||f2&(1<<21)!=0{flags|=1;}
                if f&1!=0{flags|=4;}
                if dec.is_a(r as usize,"BSShaderNoLightingProperty"){flags|=2;}
            }
            if r>=0&&dec.is_a(r as usize,"NiAlphaProperty"){
                let f=p.int("flags").unwrap_or(0) as u32;
                if f&1!=0&&f&(1<<9)==0{flags|=8;let src=(f>>1)&15;let dst=(f>>5)&15;
                    if dst==0&&(src==0||src==6){flags|=16;}else if src==4&&dst==1{flags|=32;}
                }
            }
            if normal.is_none(){
                if let Some(set)=p.block_ref("texture_set").and_then(|r|dec.get(r)){
                    if let Some(Value::Str{text:Some(path),..})=set.list("textures").and_then(|l|l.get(1)){
                        if !path.is_empty(){normal=Some(path.clone());}
                    }
                }
            }
            if roughness.is_none()&&r>=0&&dec.is_a(r as usize,"NiMaterialProperty"){
                if let Some(g)=p.float("glossiness"){if g.is_finite()&&g>=0.0{
                    roughness=Some(((2.0/(g+2.0)).powf(0.25).clamp(0.22,1.0)*255.0) as u8);
                }}
            }
        }
    }
    (normal,roughness.unwrap_or(230),flags)
}
fn normal_texture(vfs:&Vfs,raw:&str,textures:&mut BTreeMap<String,Image>)->Option<String>{
    let path=nvf_assets::texture::resolved_path(raw,|p|vfs.exists(p));
    let key=format!("normal:{path}");
    if textures.contains_key(&key){return Some(key);}
    if textures.keys().filter(|k|k.starts_with("normal:")).count()>=48{return None;}
    let bytes=vfs.read_at_most(&path,LIMIT,LIMIT)?.ok()?;
    let dds=fnv_dds::Dds::parse(&bytes).ok()?;
    if dds.header.width>2048||dds.header.height>2048{return None;}
    let mut image=nvf_assets::texture::dds_image(&bytes,false,false).or_else(|_|nvf_assets::texture::dds_image_top(&bytes,false,false)).ok()?;
    // Only the verified RGB(A) representation, never interpret two-channel
    // or signed data as a three-component normal.
    if image.texture_descriptor.format!=bevy::render::render_resource::TextureFormat::Rgba8Unorm{return None;}
    // Keep authored mip levels but omit oversized top levels of optional normal
    // maps. Diffuse maps retain their original resolution and alpha.
    let d=&image.texture_descriptor;
    let (mut w,mut h,mut mips)=(d.size.width,d.size.height,d.mip_level_count);
    let mut offset=0usize;
    while w.max(h)>512&&mips>1{offset+=w as usize*h as usize*4;w=(w/2).max(1);h=(h/2).max(1);mips-=1;}
    if offset>0{
        if let Some(data)=image.data.as_mut(){if offset<data.len(){let tail=data.split_off(offset);*data=tail;image.texture_descriptor.size.width=w;image.texture_descriptor.size.height=h;image.texture_descriptor.mip_level_count=mips;}}
    }
    image.sampler=nvf_assets::texture::sampler();
    textures.insert(key.clone(),image);Some(key)
}
struct RawShape {
    positions: Vec<[f32;3]>,
    normals: Vec<[f32;3]>,
    uv: Vec<[f32;2]>,
    colors:Vec<[f32;4]>,
    indices: Vec<u32>,
    texture: Option<String>,
    alpha: Option<f32>,
    look:Surface,
    motion:Option<Motion>,
}

pub(super) fn candidate(vfs:&Vfs,schema:&Schema,path:&str,normalize:bool)->Option<Preview>{candidate_inner(vfs,schema,path,normalize,false,&[],false)}
pub(super) fn lod_candidate(vfs:&Vfs,schema:&Schema,path:&str)->Option<Preview>{candidate_inner(vfs,schema,path,false,true,&[],false)}
pub(super) fn variant(vfs:&Vfs,schema:&Schema,path:&str,swaps:&[fnv_world::alt_textures::AltTexture],local_door:bool)->Option<Preview>{candidate_inner(vfs,schema,path,false,false,swaps,local_door)}
fn candidate_inner(vfs: &Vfs, schema: &Schema, path: &str, normalize: bool, lod:bool,swaps:&[fnv_world::alt_textures::AltTexture],local_door:bool) -> Option<Preview> {
    let bytes = vfs.read_at_most(path, LIMIT, LIMIT)?.ok()?;
    let file = NifFile::parse(&bytes, Some(schema)).ok()?;
    if file.blocks.len() > if lod{8192}else{4096} { return None; }
    let dec = Decoded::new(&file, &bytes, schema);
    let objects = scene_objects(&file, &dec);
    // Match MODS/MO2S/MO4S exactly as the desktop reader: geometry index wins,
    // falling back to case-insensitive shape name only if the index is absent.
    let mut swap_of=HashMap::new();
    if !swaps.is_empty(){
        let order=fnv_nif::scene::geometry_order(&objects);
        let shapes:Vec<_>=objects.iter().filter(|o|!o.is_node).filter_map(|o|Some((o.block,o.name.as_deref(),*order.get(&o.block)?))).collect();
        let named:Vec<_>=shapes.iter().map(|s|(s.1,s.2)).collect();
        for e in swaps{for i in fnv_world::alt_textures::targets(e,&named){swap_of.insert(shapes[i].0,&e.textures);}}
    }
    let mut tracks=if !normalize&&!lod&&(path.contains("windmill")||path.contains("signgoodsprings")||path.contains("gs-saloon-sign")||path.contains("fanproxy")){nvf_assets::model::free_transform_tracks(&file,&dec)}else{Vec::new()};
    if !normalize&&!lod&&(path.contains("windmill")||path.contains("signgoodsprings")||path.contains("gs-saloon-sign")||path.contains("fanproxy")){
        // Some windmill models use manager-driven sequences rather than free controllers.
        for seq in fnv_nif::anim::sequences(&file,&dec){
            let clip=nvf_assets::anim_play::Clip::from_sequence(&seq);
            let name=clip.name.to_ascii_lowercase();
            if !(name.contains("idle")||name.contains("loop")||name.contains("spin")||name.contains("swing"))||clip.check().is_err()||clip.stop<=clip.start{continue;}
            let cycle=nvf_assets::anim_play::OwnCycle{start:clip.start,stop:clip.stop,frequency:clip.frequency.max(0.001),phase:0.0,cycle_type:0};
            for (name,track) in clip.tracks{if !tracks.iter().any(|(n,_,_)|n.eq_ignore_ascii_case(&name)){tracks.push((name,track,cycle));}}
        }
        // For an explicitly spinning windmill, accept its inactive standalone
        // controller when no sequence or active controller supplied that node.
        if tracks.is_empty(){
            if let Some(clip)=nvf_assets::model::effect_clip(&file,&dec,None){
                if clip.stop>clip.start&&clip.check().is_ok(){
                    let cycle=nvf_assets::anim_play::OwnCycle{start:clip.start,stop:clip.stop,frequency:clip.frequency.max(0.001),phase:0.0,cycle_type:0};
                    tracks.extend(clip.tracks.into_iter().map(|(n,t)|(n,t,cycle)));
                }
            }
        }
    }
    if local_door{
        // Use the authored opening sequence. Non-opening/locked/static meshes are not guessed.
        for seq in fnv_nif::anim::sequences(&file,&dec){
            let clip=nvf_assets::anim_play::Clip::from_sequence(&seq);
            let name=clip.name.to_ascii_lowercase();
            if !name.contains("open")||clip.check().is_err()||clip.stop<=clip.start{continue;}
            let cycle=nvf_assets::anim_play::OwnCycle{start:clip.start,stop:clip.stop,frequency:clip.frequency.max(0.001),phase:0.0,cycle_type:2};
            tracks=clip.tracks.into_iter().map(|(n,t)|(n,t,cycle)).collect();break;
        }
    }
    let morphs:HashMap<usize,_>=if !normalize&&!lod{
        fnv_nif::anim::geom_morphers(&file,&dec).into_iter().filter_map(|mut g|{
            let target=usize::try_from(g.target).ok()?;
            if !g.is_free()||!g.relative||g.morphs.len()<2||g.morphs.iter().any(|m|m.vectors.len()!=g.num_vertices)||!g.moves(){return None;}
            if (g.flags>>1)&3==2{
                let seam=(1..g.morphs.len()).map(|i|(g.weight_at(i,g.start_time)-g.weight_at(i,g.stop_time)).abs()).fold(0.0,f32::max);
                if seam>0.01{return None;}g.flags&=!0x6;
            }
            Some((target,g))
        }).collect()
    }else{HashMap::new()};
    let by_block: HashMap<_,_> = objects.iter().map(|o| (o.block,o)).collect();
    let mut shapes = Vec::new();
    let mut textures = BTreeMap::new();
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    let mut vertices = 0usize;
    let mut triangles = 0usize;
    let mut textured = 0usize;
    for obj in objects.iter().filter(|o| !o.is_node) {
        if shapes.len() >= if lod{384}else{192} { if lod{break;}return None; }
        let Some(ancestors) = chain(obj, &by_block) else { continue };
        if ancestors.iter().any(|o| {
            dec.blocks[o.block].as_ref().ok().and_then(|s| s.int("flags")).unwrap_or(0) & 1 != 0 ||
            o.name.as_ref().is_some_and(|n| {
                let n = n.to_ascii_lowercase();
                n.contains("collision") || n.contains("editor marker") || n.contains("shadow")
            })
        }) { continue; }
        let Ok(shape) = &dec.blocks[obj.block] else { continue };
        if shape.block_ref("skin_instance").is_some_and(|r| r >= 0) && !(path.contains("flag")&&morphs.contains_key(&obj.block)){ continue; }
        let Some(data) = shape.block_ref("data").and_then(|r| dec.get(r)) else { continue };
        let md = mesh_data(data);
        let n = md.positions.len();
        if n < 3 || md.triangles.is_empty() { continue; }
        if vertices + n > 150_000 || triangles + md.triangles.len() > 250_000 { if lod{continue;}return None; }
        let mut positions = Vec::with_capacity(n);
        let mut normals = Vec::with_capacity(n);
        let have_normals = md.normals.len() == n;
        // Apply the source node transforms from leaf to root, then Z-up to Y-up.
        let mut valid = true;
        for (i, p) in md.positions.iter().enumerate() {
            let mut p = Vec3::from_array(*p);
            let mut normal = if have_normals { Vec3::from_array(md.normals[i]) } else { Vec3::ZERO };
            for a in &ancestors {
                // The placed reference replaces the first NIF root's own pose.
                if !normalize && !lod && file.footer.roots.first().copied()==Some(a.block as i32) {continue;}
                let t = &a.transform;
                let m = Mat3::from_cols_array(&t.rotation).transpose();
                p = m * (p * t.scale) + Vec3::from_array(t.translation);
                normal = m * normal;
            }
            p = Vec3::new(p.x, p.z, -p.y);
            normal = Vec3::new(normal.x, normal.z, -normal.y).normalize_or_zero();
            if !p.is_finite() || p.abs().max_element() > 1.0e7 || !normal.is_finite() { valid = false; break; }
            positions.push(p.to_array());
            if have_normals { normals.push(normal.to_array()); }
        }
        if !valid { continue; }
        let indices: Vec<u32> = md.triangles.into_iter().filter(|t| t.iter().all(|i| (*i as usize) < n) && t[0]!=t[1] && t[1]!=t[2] && t[0]!=t[2]).flatten().collect();
        if indices.is_empty() { continue; }
        let uv = md.uv_sets.into_iter().next().filter(|u| u.len()==n && u.iter().flatten().all(|f| f.is_finite())).unwrap_or_default();
        let mut texture = None;
        let mut missing_diffuse=None;
        let alpha = alpha_cutoff(&dec, &ancestors).or_else(||lod.then_some(0.5));
        if !uv.is_empty() {
            if let Some(raw) = swap_of.get(&obj.block).and_then(|s|s[0].clone()).or_else(||diffuse(&dec, &ancestors)) {
                let key = nvf_assets::texture::resolved_path(&raw, |p| vfs.exists(p));
                if !textures.contains_key(&key) && textures.keys().filter(|k:&&String|!k.starts_with("normal:")).count() < if normalize { 8 } else { 64 } {
                    if let Some(Ok(bytes)) = vfs.read_at_most(&key, LIMIT, LIMIT) {
                        // Limit decoded RGBA memory; no BC GPU capability assumed.
                        if let Ok(dds) = fnv_dds::Dds::parse(&bytes) {
                            if dds.header.width <= 2048 && dds.header.height <= 2048 {
                                let decoded=if lod||normalize{nvf_assets::texture::dds_image_top(&bytes,true,false)}else{nvf_assets::texture::dds_image(&bytes,true,false).or_else(|_|nvf_assets::texture::dds_image_top(&bytes,true,false))};
                                if let Ok(mut image) = decoded {
                                    image.sampler = nvf_assets::texture::sampler();
                                    textures.insert(key.clone(), image);
                                }
                            }
                        }
                    }
                }
                if textures.contains_key(&key) { texture = Some(key); textured += 1; }
                else{missing_diffuse=Some(key);}
            }
        }
        // The flat iOS path cannot draw skinned, untextured flag helper geometry.
        // Keep the authored textured cloth, not the opaque helper surfaces.
        if path.contains("flag")&&shape.block_ref("skin_instance").is_some_and(|r|r>=0)&&texture.is_none(){continue;}
        let mut look=Surface::default();
        look.missing_diffuse=missing_diffuse;
        if let Some(g)=morphs.get(&obj.block).filter(|g|g.num_vertices==n){
            // Static iOS meshes bake ancestor transforms; morph offsets use the
            // same linear transforms (no translations), then Z-up to Y-up.
            let convert_offset=|v:[f32;3]|{
                let mut p=Vec3::from_array(v);
                for a in &ancestors{
                    if file.footer.roots.first().copied()==Some(a.block as i32){continue;}
                    let t=&a.transform;p=Mat3::from_cols_array(&t.rotation).transpose()*(p*t.scale);
                }
                [p.x,p.z,-p.y]
            };
            look.morph=Some(std::sync::Arc::new(nvf_assets::morph::ShapeMorph{
                label:format!("{path}:{}",obj.block),base:positions.clone(),
                offsets:g.morphs[1..].iter().map(|m|(m.vectors.iter().copied().map(convert_offset).collect(),m.weight.clone())).collect(),
                cycle:nvf_assets::anim_play::OwnCycle{start:g.start_time,stop:g.stop_time,frequency:g.frequency.max(1e-6),phase:g.phase,cycle_type:(g.flags>>1)&3},
            }));
        }
        if !normalize&&!lod{
            let (raw,roughness,flags)=surface(&dec,&ancestors);look.roughness=roughness;look.flags=flags;
            if texture.is_some()&&!uv.is_empty()&&flags&3==0{
                // Prefer explicitly named normal maps, then a verified sibling _n file.
                let raw=swap_of.get(&obj.block).and_then(|s|s[1].clone()).or(raw).or_else(||texture.as_deref().and_then(|p|p.strip_suffix(".dds")).map(|p|format!("{p}_n.dds")).filter(|p|vfs.exists(p)));
                if let Some(raw)=raw{look.normal=normal_texture(vfs,&raw,&mut textures);}
            }
        }
        // Light cones/glow helper geometry without a diffuse map cannot be
        // represented as opaque StandardMaterial surfaces. The placed light remains.
        if !normalize&&!lod&&texture.is_none()&&look.flags&2!=0&&look.flags&24!=0{continue;}
        let motion=if tracks.is_empty(){None}else{motion_for(&ancestors,file.footer.roots.first().copied(),&tracks)};
        for p in &positions {
            let p = Vec3::from_array(*p); lo = lo.min(p); hi = hi.max(p);
        }
        vertices += n;
        triangles += indices.len()/3;
        let colors=if md.colors.len()==n&&md.colors.iter().flatten().all(|v|v.is_finite()){md.colors.into_iter().map(|c|[c[0].clamp(0.0,1.0),c[1].clamp(0.0,1.0),c[2].clamp(0.0,1.0),if alpha.is_some()||look.flags&8!=0{c[3].clamp(0.0,1.0)}else{1.0}]).collect()}else{Vec::new()};
        shapes.push(RawShape { positions, normals, uv, colors,indices, texture, alpha,look,motion });
    }
    if (normalize && textured == 0) || triangles == 0 || shapes.is_empty() { return None; }
    let extent = (hi-lo).max_element();
    if !extent.is_finite() || extent < 0.001 { return None; }
    let center = (hi+lo)*0.5;
    let scale = 2.8/extent;
    let shapes = shapes.into_iter().map(|mut s| {
        if normalize { for p in &mut s.positions { *p = ((Vec3::from_array(*p)-center)*scale).to_array(); } }
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, if s.look.morph.is_some(){RenderAssetUsages::all()}else{RenderAssetUsages::RENDER_WORLD});
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION,s.positions);
        let has_normals = !s.normals.is_empty();
        if has_normals { mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL,s.normals); }
        if !s.uv.is_empty() { mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0,s.uv); }
        if !s.colors.is_empty(){mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR,s.colors);}
        mesh.insert_indices(Indices::U32(s.indices));
        if !has_normals { mesh.compute_normals(); }
        if s.look.normal.is_some()&&mesh.generate_tangents().is_err(){s.look.normal=None;}
        Shape { mesh, texture:s.texture, alpha:s.alpha,look:s.look,motion:s.motion }
    }).collect();
    let collision=if normalize||lod {Vec::new()} else {
        // Original Havok shape trees are decoded by the shared engine. A model with
        // malformed collision must not prevent its valid render geometry appearing.
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(||fnv_collide::nif::collision_objects(&file,&dec).0)).unwrap_or_default()
    };
    Some(Preview { path:path.into(), shapes, textures, triangles, textured, collision })
}

pub(super) fn prepare(vfs: &Vfs, schema: &Schema) -> Result<Preview,String> {
    let mut paths = vfs.paths(|p| p.starts_with("meshes\\") && p.ends_with(".nif") &&
        !p.contains("lod") && !p.contains("marker") &&
        (p.contains("\\clutter\\") || p.contains("\\furniture\\") || p.contains("\\nv\\") || p.contains("nukacola")));
    // Prefer familiar static props; then try other clutter. Exact path is discovered
    // from the installed archives, never assumed to be present.
    paths.sort_by_key(|p| {
        if p.contains("nukacola") && !p.contains("sign") { 0 }
        else if p.contains("mailbox") || p.contains("barrel") || p.contains("crate") { 1 }
        else if p.contains("\\clutter\\") { 2 } else { 3 }
    });
    for path in paths.iter().take(64) {
        if let Ok(Some(preview)) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| candidate(vfs,schema,path,true))) {
            return Ok(preview);
        }
    }
    Err("No textured static model passed the bounded preview tests. Cube retained.".into())
}


// NiAlphaProperty bit 9 enables alpha testing; bit 0 requests blending.
// First preview uses cutout approximation for blended geometry rather than
// introducing the desktop transparent pipeline. Opaque materials stay opaque.
fn alpha_cutoff(dec: &Decoded, chain: &[&SceneObject]) -> Option<f32> {
    for obj in chain {
        let Some(shape) = dec.blocks[obj.block].as_ref().ok() else { continue };
        let Some(props) = shape.refs("properties") else { continue };
        for &r in props {
            if r < 0 || !dec.is_a(r as usize, "NiAlphaProperty") { continue; }
            let Some(prop) = dec.get(r) else { continue };
            let flags = prop.int("flags").unwrap_or(0);
            if flags & (1<<9) != 0 {
                return Some((prop.int("threshold").unwrap_or(128) as f32 / 255.0).clamp(0.01,0.99));
            }
            if flags & 1 != 0 { return Some(0.15); }
        }
    }
    None
}
