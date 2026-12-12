//! Immutable static source geometry shared across material variants on iOS.
//! The existing renderer bins by mesh ID and compatible pipeline/bind group.
//! Only source-admitted render-world-only meshes reach this pool. The key
//! includes the source and the actual finished vertex/index data, not the
//! texture set or material ID. No CPU mesh copy or strong cache owner remains.
use bevy::asset::StrongHandle;
use bevy::asset::RenderAssetUsages;
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::prelude::*;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

pub(super) type InstanceKey = [u8; 32];
const LIMIT: usize = 8192;

pub(super) fn enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| cfg!(target_os = "ios")
        && std::env::var_os("NVF_PLATINUM_GAMEPLAY_RENDERER").as_deref() != Some(std::ffi::OsStr::new("0"))
        && std::env::var_os("NVF_STATIC_GEOMETRY_INSTANCING").as_deref() != Some(std::ffi::OsStr::new("0")))
}

pub(super) fn key(path: &str, block: u32, mesh: &Mesh) -> Option<InstanceKey> {
    if mesh.asset_usage != RenderAssetUsages::RENDER_WORLD
        || mesh.primitive_topology() != PrimitiveTopology::TriangleList
    { return None; }
    let mut hash = blake3::Hasher::new();
    hash.update(&(path.len() as u64).to_le_bytes());
    hash.update(path.as_bytes());
    hash.update(&block.to_le_bytes());
    // Restrict the layout to the static NIF loader's known attributes.
    // Exact bytes preserve signed zero, tangents, UVs, alpha and topology.
    for (attribute, values) in mesh.try_attributes().ok()? {
        let tag = if attribute.id == Mesh::ATTRIBUTE_POSITION.id && attribute.format == Mesh::ATTRIBUTE_POSITION.format && matches!(values, VertexAttributeValues::Float32x3(_)) { 0u8 }
        else if attribute.id == Mesh::ATTRIBUTE_NORMAL.id && attribute.format == Mesh::ATTRIBUTE_NORMAL.format && matches!(values, VertexAttributeValues::Float32x3(_)) { 1 }
        else if attribute.id == Mesh::ATTRIBUTE_UV_0.id && attribute.format == Mesh::ATTRIBUTE_UV_0.format && matches!(values, VertexAttributeValues::Float32x2(_)) { 2 }
        else if attribute.id == Mesh::ATTRIBUTE_COLOR.id && attribute.format == Mesh::ATTRIBUTE_COLOR.format && matches!(values, VertexAttributeValues::Float32x4(_)) { 3 }
        else if attribute.id == Mesh::ATTRIBUTE_TANGENT.id && attribute.format == Mesh::ATTRIBUTE_TANGENT.format && matches!(values, VertexAttributeValues::Float32x4(_)) { 4 }
        else { return None; };
        let bytes = values.get_bytes();
        hash.update(&[tag]);
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    let indices = mesh.try_indices_option().ok().flatten()?;
    if indices.is_empty() { return None; }
    let tag = match indices { Indices::U16(_) => 16u8, Indices::U32(_) => 32u8 };
    let bytes = mesh.get_index_buffer_bytes()?;
    hash.update(&[255, tag]);
    hash.update(&(bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
    Some(*hash.finalize().as_bytes())
}

#[derive(Default)]
pub(super) struct Pool {
    entries: HashMap<InstanceKey, Weak<StrongHandle>>,
    reused: u64,
}

impl Pool {
    pub(super) fn find(&mut self, key: &InstanceKey) -> Option<Handle<Mesh>> {
        if let Some(handle) = self.entries.get(key).and_then(Weak::upgrade) {
            self.reused = self.reused.saturating_add(1);
            return Some(Handle::Strong(handle));
        }
        self.entries.remove(key);
        None
    }

    pub(super) fn remember(&mut self, key: InstanceKey, handle: &Handle<Mesh>) {
        if self.entries.len() >= LIMIT { return; }
        if let Handle::Strong(handle) = handle {
            self.entries.insert(key, Arc::downgrade(handle));
        }
    }

    pub(super) fn prune(&mut self) {
        self.entries.retain(|_, handle| handle.strong_count() != 0);
    }

    pub(super) fn stats(&self) -> (usize, u64) { (self.entries.len(), self.reused) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn triangle() -> Mesh {
        Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0f32,0.,0.],[1.,0.,0.],[0.,1.,0.]])
            .with_inserted_indices(Indices::U32(vec![0,1,2]))
    }

    #[test]
    fn identity_covers_source_layout_vertex_and_index_bytes() {
        let mesh = triangle();
        let original = key("test.nif", 4, &mesh).unwrap();
        assert_eq!(Some(original), key("test.nif", 4, &mesh.clone()));
        assert_ne!(Some(original), key("other.nif", 4, &mesh));
        assert_ne!(Some(original), key("test.nif", 5, &mesh));
        let tangent = mesh.clone().with_inserted_attribute(Mesh::ATTRIBUTE_TANGENT, vec![[1.0f32,0.,0.,1.];3]);
        assert_ne!(Some(original), key("test.nif", 4, &tangent));
        let reversed = mesh.clone().with_inserted_indices(Indices::U32(vec![2,1,0]));
        assert_ne!(Some(original), key("test.nif", 4, &reversed));
        let moved = mesh.clone().with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0f32,0.,0.],[2.,0.,0.],[0.,1.,0.]]);
        assert_ne!(Some(original), key("test.nif", 4, &moved));
        let mut dynamic = mesh;
        dynamic.asset_usage = RenderAssetUsages::all();
        assert!(key("test.nif", 4, &dynamic).is_none());
    }

    #[test]
    fn the_pool_does_not_keep_gpu_assets_alive() {
        let mesh = triangle();
        let k = key("test.nif", 4, &mesh).unwrap();
        let mut assets = Assets::<Mesh>::default();
        let handle = assets.add(mesh);
        let mut pool = Pool::default();
        pool.remember(k, &handle);
        let second = pool.find(&k).unwrap();
        assert_eq!(handle.id(), second.id());
        assert_eq!(pool.stats(), (1,1));
        drop(second);
        drop(handle);
        pool.prune();
        assert_eq!(pool.stats(), (0,1));
        assert!(pool.find(&k).is_none());
    }
}
