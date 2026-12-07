//! Experimental iOS particle instancing. One record per particle; the existing NIF
//! material still supplies blending, soft intersections, colour and depth behavior.
use bevy::{asset::RenderAssetUsages, mesh::{MeshVertexAttribute, PrimitiveTopology, VertexAttributeValues}, prelude::*};
use bevy::pbr::{PLATINUM_PARTICLE_RIGHT as RIGHT, PLATINUM_PARTICLE_UP as UP, PLATINUM_PARTICLE_UV_RECT as RECT};
use nvf_assets::NifMaterial;

pub fn enabled() -> bool {
    #[cfg(target_os="ios")]
    { crate::ios_platform::particle_instancing() }
    #[cfg(not(target_os="ios"))]
    { false }
}

pub fn eligible(material: &NifMaterial) -> bool {
    let e=&material.extension;
    material.base.unlit
        && matches!(material.base.alpha_mode, AlphaMode::Blend | AlphaMode::Premultiplied | AlphaMode::Add | AlphaMode::Multiply)
        && !e.refract && !e.depth_write && !e.first_person
        && e.solid_core.is_none() && e.blended_cutout.is_none()
        && material.base.normal_map_texture.is_none()
}

pub fn is_instance_mesh(mesh:&Mesh)->bool { mesh.attribute(RIGHT).is_some() }

pub fn instance_mesh() -> Mesh {
    let mut m=Mesh::new(PrimitiveTopology::TriangleList,RenderAssetUsages::default());
    let mut records=InstanceGeometry::default();
    records.push(Vec3::ZERO,Vec3::ZERO,Vec3::ZERO,Vec3::Z,[0.0,1.0,0.0,1.0],[0.0;4]);
    records.swap_into_mesh(&mut m);
    m
}

#[derive(Default)]
pub struct InstanceGeometry {
    centers:Vec<[f32;3]>, backs:Vec<[f32;3]>, rights:Vec<[f32;3]>, ups:Vec<[f32;3]>,
    rects:Vec<[f32;4]>, colors:Vec<[f32;4]>,
}
impl InstanceGeometry {
    pub fn clear(&mut self) {
        self.centers.clear();self.backs.clear();self.rights.clear();self.ups.clear();
        self.rects.clear();self.colors.clear();
    }
    pub fn push(&mut self,center:Vec3,right:Vec3,up:Vec3,back:Vec3,rect:[f32;4],color:[f32;4]) {
        self.centers.push(center.to_array());self.rights.push(right.to_array());
        self.ups.push(up.to_array());self.backs.push(back.to_array());
        self.rects.push(rect);self.colors.push(color);
    }
    pub fn swap_into_mesh(&mut self,mesh:&mut Mesh) {
        swap3(mesh,Mesh::ATTRIBUTE_POSITION,&mut self.centers);
        swap3(mesh,Mesh::ATTRIBUTE_NORMAL,&mut self.backs);
        swap3(mesh,RIGHT,&mut self.rights);
        swap3(mesh,UP,&mut self.ups);
        swap4(mesh,RECT,&mut self.rects);
        swap4(mesh,Mesh::ATTRIBUTE_COLOR,&mut self.colors);
    }
}
fn trim<T>(v:&mut Vec<T>) { if v.len()<v.capacity()/4 { v.shrink_to(v.len().saturating_mul(2)); } }
fn swap3(mesh:&mut Mesh,attr:MeshVertexAttribute,data:&mut Vec<[f32;3]>) {
    trim(data);
    if let Some(VertexAttributeValues::Float32x3(old))=mesh.attribute_mut(attr.id) {
        std::mem::swap(old,data);
    } else { mesh.insert_attribute(attr,std::mem::take(data)); }
}
fn swap4(mesh:&mut Mesh,attr:MeshVertexAttribute,data:&mut Vec<[f32;4]>) {
    trim(data);
    if let Some(VertexAttributeValues::Float32x4(old))=mesh.attribute_mut(attr.id) {
        std::mem::swap(old,data);
    } else { mesh.insert_attribute(attr,std::mem::take(data)); }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_record_per_particle_and_no_indices() {
        let mut m=instance_mesh();
        let mut g=InstanceGeometry::default();
        for i in 0..7 {g.push(Vec3::splat(i as f32),Vec3::X,Vec3::Y,Vec3::Z,[0.2,0.3,0.4,0.5],[1.0;4]);}
        g.swap_into_mesh(&mut m);
        assert_eq!(m.count_vertices(),7);
        assert!(m.indices().is_none());
        assert!(is_instance_mesh(&m));
        g.clear();
        g.push(Vec3::ONE,Vec3::X,Vec3::Y,Vec3::Z,[0.0,1.0,0.0,1.0],[1.0;4]);
        g.swap_into_mesh(&mut m);
        assert_eq!(m.count_vertices(),1);
    }
}
