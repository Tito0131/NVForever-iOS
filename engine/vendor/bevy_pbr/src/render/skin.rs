use core::mem::{self, size_of};

use bevy_asset::{prelude::AssetChanged, Assets};
use bevy_camera::visibility::ViewVisibility;
use bevy_ecs::prelude::*;
use bevy_math::Mat4;
use bevy_mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes};
use bevy_render::render_resource::{Buffer, BufferDescriptor};
use bevy_render::settings::WgpuLimits;
use bevy_render::sync_world::{MainEntity, MainEntityHashMap};
use bevy_render::{
    batching::NoAutomaticBatching,
    render_resource::BufferUsages,
    renderer::{RenderDevice, RenderQueue},
    Extract,
};
use bevy_transform::prelude::GlobalTransform;
use offset_allocator::{Allocation, Allocator};
use tracing::error;

/// Maximum number of joints supported for skinned meshes.
///
/// It is used to allocate buffers.
/// The correctness of the value depends on the GPU/platform.
/// The current value is chosen because it is guaranteed to work everywhere.
/// To allow for bigger values, a check must be made for the limits
/// of the GPU at runtime, which would mean not using consts anymore.
pub const MAX_JOINTS: usize = 256;

/// The total number of joints we support.
///
/// This is 256 GiB worth of joint matrices, which we will never hit under any
/// reasonable circumstances.
const MAX_TOTAL_JOINTS: u32 = 1024 * 1024 * 1024;

/// The number of joints that we allocate at a time.
///
/// Some hardware requires that uniforms be allocated on 256-byte boundaries, so
/// we need to allocate 4 64-byte matrices at a time to satisfy alignment
/// requirements.
const JOINTS_PER_ALLOCATION_UNIT: u32 = (256 / size_of::<Mat4>()) as u32;

/// The location of the first joint matrix in the skin uniform buffer.
#[derive(Clone, Copy)]
pub struct SkinByteOffset {
    /// The byte offset of the first joint matrix.
    pub byte_offset: u32,
}

impl SkinByteOffset {
    /// Index to be in address space based on the size of a skin uniform.
    const fn from_index(index: usize) -> Self {
        SkinByteOffset {
            byte_offset: (index * size_of::<Mat4>()) as u32,
        }
    }

    /// Returns this skin index in elements (not bytes).
    ///
    /// Each element is a 4x4 matrix.
    pub fn index(&self) -> u32 {
        self.byte_offset / size_of::<Mat4>() as u32
    }
}

/// The GPU buffers containing joint matrices for all skinned meshes.
///
/// This is double-buffered: we store the joint matrices of each mesh for the
/// previous frame in addition to those of each mesh for the current frame. This
/// is for motion vector calculation. Every frame, we swap buffers and overwrite
/// the joint matrix buffer from two frames ago with the data for the current
/// frame.
///
/// Notes on implementation: see comment on top of the `extract_skins` system.
#[derive(Resource)]
pub struct SkinUniforms {
    /// The CPU-side buffer that stores the joint matrices for skinned meshes in
    /// the current frame.
    pub current_staging_buffer: Vec<Mat4>,
    /// The GPU-side buffer that stores the joint matrices for skinned meshes in
    /// the current frame.
    pub current_buffer: Buffer,
    /// The GPU-side buffer that stores the joint matrices for skinned meshes in
    /// the previous frame.
    pub prev_buffer: Buffer,
    /// The offset allocator that manages the placement of the joints within the
    /// [`Self::current_buffer`].
    allocator: Allocator,
    /// Allocation information that we keep about each skin.
    skin_uniform_info: MainEntityHashMap<SkinUniformInfo>,
    /// The total number of joints in the scene.
    ///
    /// We use this as part of our heuristic to decide whether to use
    /// fine-grained change detection.
    total_joints: usize,
    idle_without_joints: bool,
    // Logical upload extent, distinct from historical allocated capacity.
    // Recompute only when a removal may invalidate the maximum.
    live_joint_end: usize,
    live_joint_end_dirty: bool,
    // Each physical buffer accumulates changes since its last upload.
    // The ranges swap with the buffers, preserving two-frame history.
    pending_current: DirtyJoints,
    pending_previous: DirtyJoints,
}

#[derive(Default, Debug, PartialEq, Eq)]
struct DirtyJoints(Option<core::ops::Range<usize>>);
impl DirtyJoints {
    fn mark(&mut self, index: usize) {
        match &mut self.0 {
            Some(range) => { range.start = range.start.min(index); range.end = range.end.max(index + 1); }
            None => self.0 = Some(index..index + 1),
        }
    }
    fn take(&mut self, live_end: usize) -> Option<core::ops::Range<usize>> {
        let range = self.0.take()?;
        let end = range.end.min(live_end);
        (range.start < end).then_some(range.start..end)
    }
}
fn platinum_dirty_skin_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| cfg!(target_os = "ios")
        && std::env::var_os("NVF_PLATINUM_DIRTY_SKIN").as_deref() == Some(std::ffi::OsStr::new("1")))
}
#[cfg(target_os = "ios")]
static DIRTY_SKIN_BYTES_SKIPPED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static DIRTY_SKIN_WRITES_SKIPPED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
pub fn platinum_dirty_skin_totals() -> (bool,u64,u64) {
    use core::sync::atomic::Ordering::Relaxed;
    (platinum_dirty_skin_enabled(), DIRTY_SKIN_BYTES_SKIPPED.load(Relaxed), DIRTY_SKIN_WRITES_SKIPPED.load(Relaxed))
}

fn platinum_skin_extent_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| cfg!(target_os = "ios")
        && std::env::var_os("NVF_PLATINUM_SKIN_EXTENT").as_deref()
            != Some(std::ffi::OsStr::new("0")))
}
#[cfg(target_os = "ios")]
static SKIN_TRAILING_BYTES_SKIPPED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static SKIN_EXTENT_RECOMPUTES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// Logical upload savings, not physical memory or GPU bandwidth measurements.
#[cfg(target_os = "ios")]
pub fn platinum_skin_extent_totals() -> (bool, u64, u64) {
    use core::sync::atomic::Ordering::Relaxed;
    (platinum_skin_extent_enabled(), SKIN_TRAILING_BYTES_SKIPPED.load(Relaxed),
        SKIN_EXTENT_RECOMPUTES.load(Relaxed))
}
fn platinum_idle_skin_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| cfg!(target_os = "ios")
        && std::env::var_os("NVF_PLATINUM_IDLE_SKIN").as_deref()
            != Some(std::ffi::OsStr::new("0")))
}
#[cfg(target_os = "ios")]
static IDLE_SKIN_UPLOADS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static IDLE_SKIN_BYTES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "ios")]
static IDLE_SKIN_SCAN_SKIPS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// Counts skipped stale staging uploads and joint scans.
#[cfg(target_os = "ios")]
pub fn platinum_idle_skin_totals() -> (bool, u64, u64, u64) {
    use core::sync::atomic::Ordering::Relaxed;
    (platinum_idle_skin_enabled(), IDLE_SKIN_UPLOADS.load(Relaxed),
        IDLE_SKIN_BYTES.load(Relaxed), IDLE_SKIN_SCAN_SKIPS.load(Relaxed))
}

pub fn skin_uniforms_from_world(device: Res<RenderDevice>, mut commands: Commands) {
    let buffer_usages = (if skins_use_uniform_buffers(&device.limits()) {
        BufferUsages::UNIFORM
    } else {
        BufferUsages::STORAGE
    }) | BufferUsages::COPY_DST;

    // Create the current and previous buffer with the minimum sizes.
    //
    // These will be swapped every frame.
    let current_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("skin uniform buffer"),
        size: MAX_JOINTS as u64 * size_of::<Mat4>() as u64,
        usage: buffer_usages,
        mapped_at_creation: false,
    });
    let prev_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("skin uniform buffer"),
        size: MAX_JOINTS as u64 * size_of::<Mat4>() as u64,
        usage: buffer_usages,
        mapped_at_creation: false,
    });

    let res = SkinUniforms {
        current_staging_buffer: vec![],
        current_buffer,
        prev_buffer,
        allocator: Allocator::new(MAX_TOTAL_JOINTS),
        skin_uniform_info: MainEntityHashMap::default(),
        total_joints: 0,
        idle_without_joints: false,
        live_joint_end: 0,
        live_joint_end_dirty: false,
        pending_current: DirtyJoints::default(),
        pending_previous: DirtyJoints::default(),
    };

    commands.insert_resource(res);
}

impl SkinUniforms {
    // Compare actual matrices, not merely change ticks. New allocations
    // must mark both physical buffers even when their bytes are identical:
    // one may still contain data belonging to a previous allocation.
    fn stage_joint(&mut self, index: usize, value: Mat4, force: bool) {
        let changed = force || self.current_staging_buffer[index] != value;
        self.current_staging_buffer[index] = value;
        if changed && platinum_dirty_skin_enabled() {
            self.pending_current.mark(index);
            self.pending_previous.mark(index);
        }
    }

    /// Returns the current offset in joints of the skin in the buffer.
    pub fn skin_index(&self, skin: MainEntity) -> Option<u32> {
        self.skin_uniform_info
            .get(&skin)
            .map(SkinUniformInfo::offset)
    }

    /// Returns the current offset in bytes of the skin in the buffer.
    pub fn skin_byte_offset(&self, skin: MainEntity) -> Option<SkinByteOffset> {
        self.skin_uniform_info.get(&skin).map(|skin_uniform_info| {
            SkinByteOffset::from_index(skin_uniform_info.offset() as usize)
        })
    }

    /// Returns an iterator over all skins in the scene.
    pub fn all_skins(&self) -> impl Iterator<Item = &MainEntity> {
        self.skin_uniform_info.keys()
    }
}

/// Allocation information about each skin.
struct SkinUniformInfo {
    /// The allocation of the joints within the [`SkinUniforms::current_buffer`].
    allocation: Allocation,
    /// The entities that comprise the joints.
    joints: Vec<MainEntity>,
}

impl SkinUniformInfo {
    /// The offset in joints within the [`SkinUniforms::current_staging_buffer`].
    fn offset(&self) -> u32 {
        self.allocation.offset * JOINTS_PER_ALLOCATION_UNIT
    }
}

/// Returns true if skinning must use uniforms (and dynamic offsets) because
/// storage buffers aren't supported on the current platform.
pub fn skins_use_uniform_buffers(limits: &WgpuLimits) -> bool {
    bevy_render::storage_buffers_are_unsupported(limits)
}

/// Uploads the buffers containing the joints to the GPU.
pub fn prepare_skins(
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    uniform: ResMut<SkinUniforms>,
) {
    let uniform = uniform.into_inner();

    // Preserve allocation capacity, but never upload stale high-water data
    // when no live skin owns any joints.
    if platinum_idle_skin_enabled() && uniform.total_joints == 0 {
        uniform.idle_without_joints = true;
        #[cfg(target_os = "ios")]
        if !uniform.current_staging_buffer.is_empty() {
            use core::sync::atomic::Ordering::Relaxed;
            IDLE_SKIN_UPLOADS.fetch_add(1, Relaxed);
            IDLE_SKIN_BYTES.fetch_add((uniform.current_staging_buffer.len() * size_of::<Mat4>()) as u64, Relaxed);
        }
        return;
    }
    if uniform.current_staging_buffer.is_empty() { return; }
    let resumed = mem::take(&mut uniform.idle_without_joints);
    let full_len = uniform.current_staging_buffer.len();
    // Keep the original high-water allocation and every existing joint
    // offset. Only omit the trailing region that no live skin references.
    let upload_len = if platinum_skin_extent_enabled() && uniform.total_joints != 0 {
        debug_assert!(uniform.live_joint_end <= full_len);
        if uniform.live_joint_end > 0 && uniform.live_joint_end <= full_len {
            uniform.live_joint_end
        } else { full_len }
    } else { full_len };

    // Swap current and previous buffers.
    mem::swap(&mut uniform.current_buffer, &mut uniform.prev_buffer);
    mem::swap(&mut uniform.pending_current, &mut uniform.pending_previous);

    // Resize the buffers if necessary. Include extra space equal to `MAX_JOINTS`
    // because we need to be able to bind a full uniform buffer's worth of data
    // if skins use uniform buffers on this platform.
    let needed_size = (upload_len as u64 + MAX_JOINTS as u64)
        * size_of::<Mat4>() as u64;
    let recreated = uniform.current_buffer.size() < needed_size;
    if recreated {
        let mut new_size = uniform.current_buffer.size();
        while new_size < needed_size {
            // 1.5× growth factor.
            new_size = (new_size + new_size / 2).next_multiple_of(4);
        }

        // Create the new buffers.
        let buffer_usages = if skins_use_uniform_buffers(&render_device.limits()) {
            BufferUsages::UNIFORM
        } else {
            BufferUsages::STORAGE
        } | BufferUsages::COPY_DST;
        uniform.current_buffer = render_device.create_buffer(&BufferDescriptor {
            label: Some("skin uniform buffer"),
            usage: buffer_usages,
            size: new_size,
            mapped_at_creation: false,
        });
        uniform.prev_buffer = render_device.create_buffer(&BufferDescriptor {
            label: Some("skin uniform buffer"),
            usage: buffer_usages,
            size: new_size,
            mapped_at_creation: false,
        });

        // We've created a new `prev_buffer` but we don't have the previous joint
        // data needed to fill it out correctly. Use the current joint data
        // instead.
        //
        // TODO: This is a bug - will cause motion blur to ignore joint movement
        // for one frame.
        render_queue.write_buffer(
            &uniform.prev_buffer,
            0,
            bytemuck::must_cast_slice(&uniform.current_staging_buffer[..upload_len]),
        );
    } else if resumed {
        // Initialize both history sides on the first visible frame.
        render_queue.write_buffer(&uniform.prev_buffer, 0,
            bytemuck::must_cast_slice(&uniform.current_staging_buffer[..upload_len]));
    }

    // A physical buffer was last updated two frames ago. The accumulated
    // dirty span includes both intervening frames, not just this frame.
    // Full initialization remains mandatory on resize and idle recovery.
    let dirty = platinum_dirty_skin_enabled();
    if dirty && !recreated && !resumed {
        let range = uniform.pending_current.take(upload_len);
        let written = range.as_ref().map_or(0, |r| r.len());
        if let Some(range) = range {
            render_queue.write_buffer(&uniform.current_buffer,
                (range.start * size_of::<Mat4>()) as u64,
                bytemuck::must_cast_slice(&uniform.current_staging_buffer[range]));
        }
        #[cfg(target_os = "ios")]
        {
            use core::sync::atomic::Ordering::Relaxed;
            DIRTY_SKIN_BYTES_SKIPPED.fetch_add(((upload_len - written) * size_of::<Mat4>()) as u64, Relaxed);
            if written == 0 { DIRTY_SKIN_WRITES_SKIPPED.fetch_add(1, Relaxed); }
        }
    } else {
        render_queue.write_buffer(&uniform.current_buffer, 0,
            bytemuck::must_cast_slice(&uniform.current_staging_buffer[..upload_len]));
        // Both buffers were fully initialized above on resize/resumption.
        uniform.pending_current = DirtyJoints::default();
        if recreated || resumed { uniform.pending_previous = DirtyJoints::default(); }
    }

    #[cfg(target_os = "ios")]
    if upload_len < full_len {
        let writes = if recreated || resumed { 2 } else { 1 };
        SKIN_TRAILING_BYTES_SKIPPED.fetch_add(((full_len - upload_len) * size_of::<Mat4>() * writes) as u64,
            core::sync::atomic::Ordering::Relaxed);
    }

    // We don't need to write `uniform.prev_buffer` because we already wrote it
    // last frame, and the data should still be on the GPU.
}

// Notes on implementation:
// We define the uniform binding as an array<mat4x4<f32>, N> in the shader,
// where N is the maximum number of Mat4s we can fit in the uniform binding,
// which may be as little as 16kB or 64kB. But, we may not need all N.
// We may only need, for example, 10.
//
// If we used uniform buffers ‘normally’ then we would have to write a full
// binding of data for each dynamic offset binding, which is wasteful, makes
// the buffer much larger than it needs to be, and uses more memory bandwidth
// to transfer the data, which then costs frame time So @superdump came up
// with this design: just bind data at the specified offset and interpret
// the data at that offset as an array<T, N> regardless of what is there.
//
// So instead of writing N Mat4s when you only need 10, you write 10, and
// then pad up to the next dynamic offset alignment. Then write the next.
// And for the last dynamic offset binding, make sure there is a full binding
// of data after it so that the buffer is of size
// `last dynamic offset` + `array<mat4x4<f32>>`.
//
// Then when binding the first dynamic offset, the first 10 entries in the array
// are what you expect, but if you read the 11th you’re reading ‘invalid’ data
// which could be padding or could be from the next binding.
//
// In this way, we can pack ‘variable sized arrays’ into uniform buffer bindings
// which normally only support fixed size arrays. You just have to make sure
// in the shader that you only read the values that are valid for that binding.
pub fn extract_skins(
    skin_uniforms: ResMut<SkinUniforms>,
    skinned_meshes: Extract<Query<(Entity, &SkinnedMesh)>>,
    changed_skinned_meshes: Extract<
        Query<
            (Entity, &ViewVisibility, &SkinnedMesh),
            Or<(
                Changed<ViewVisibility>,
                Changed<SkinnedMesh>,
                AssetChanged<SkinnedMesh>,
            )>,
        >,
    >,
    skinned_mesh_inverse_bindposes: Extract<Res<Assets<SkinnedMeshInverseBindposes>>>,
    changed_transforms: Extract<Query<(Entity, &GlobalTransform), Changed<GlobalTransform>>>,
    joints: Extract<Query<&GlobalTransform>>,
    mut removed_skinned_meshes_query: Extract<RemovedComponents<SkinnedMesh>>,
) {
    let skin_uniforms = skin_uniforms.into_inner();

    // Find skins that have become visible or invisible on this frame. Allocate,
    // reallocate, or free space for them as necessary.
    add_or_delete_skins(
        skin_uniforms,
        &changed_skinned_meshes,
        &skinned_mesh_inverse_bindposes,
        &joints,
    );

    // Extract the transforms for all joints from the scene, and write them into
    // the staging buffer at the appropriate spot.
    // The change/asset handling above and removal processing below still run.
    let skip_joint_scan = platinum_idle_skin_enabled() && skin_uniforms.skin_uniform_info.is_empty();
    #[cfg(target_os = "ios")]
    if skip_joint_scan {
        IDLE_SKIN_SCAN_SKIPS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    }
    for (skin_entity, skin) in skinned_meshes.iter().take(if skip_joint_scan { 0 } else { usize::MAX }) {
        extract_joints_for_skin(
            skin_entity.into(),
            skin,
            skin_uniforms,
            &changed_skinned_meshes,
            &skinned_mesh_inverse_bindposes,
            &changed_transforms,
        );
    }

    // Delete skins that became invisible.
    for skinned_mesh_entity in removed_skinned_meshes_query.read() {
        // Only remove a skin if we didn't pick it up in `add_or_delete_skins`.
        // It's possible that a necessary component was removed and re-added in
        // the same frame.
        if !changed_skinned_meshes.contains(skinned_mesh_entity) {
            remove_skin(skin_uniforms, skinned_mesh_entity.into());
        }
    }
    // Finalize once after all additions/removals, never per removed skin.
    if platinum_skin_extent_enabled() && skin_uniforms.live_joint_end_dirty {
        skin_uniforms.live_joint_end = skin_uniforms.skin_uniform_info.values()
            .filter(|info| !info.joints.is_empty())
            .map(|info| info.offset() as usize + info.joints.len())
            .max().unwrap_or(0);
        skin_uniforms.live_joint_end_dirty = false;
        #[cfg(target_os = "ios")]
        SKIN_EXTENT_RECOMPUTES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    }
}

/// Searches for all skins that have become visible or invisible this frame and
/// allocations for them as necessary.
fn add_or_delete_skins(
    skin_uniforms: &mut SkinUniforms,
    changed_skinned_meshes: &Query<
        (Entity, &ViewVisibility, &SkinnedMesh),
        Or<(
            Changed<ViewVisibility>,
            Changed<SkinnedMesh>,
            AssetChanged<SkinnedMesh>,
        )>,
    >,
    skinned_mesh_inverse_bindposes: &Assets<SkinnedMeshInverseBindposes>,
    joints: &Query<&GlobalTransform>,
) {
    // Find every skinned mesh that changed one of (1) visibility; (2) joint
    // entities (part of `SkinnedMesh`); (3) the associated
    // `SkinnedMeshInverseBindposes` asset.
    for (skinned_mesh_entity, skinned_mesh_view_visibility, skinned_mesh) in changed_skinned_meshes
    {
        // Remove the skin if it existed last frame.
        let skinned_mesh_entity = MainEntity::from(skinned_mesh_entity);
        remove_skin(skin_uniforms, skinned_mesh_entity);

        // If the skin is invisible, we're done.
        if !(*skinned_mesh_view_visibility).get() {
            continue;
        }

        // Initialize the skin.
        add_skin(
            skinned_mesh_entity,
            skinned_mesh,
            skin_uniforms,
            skinned_mesh_inverse_bindposes,
            joints,
        );
    }
}

/// Extracts all joints for a single skin and writes their transforms into the
/// CPU staging buffer.
fn extract_joints_for_skin(
    skin_entity: MainEntity,
    skin: &SkinnedMesh,
    skin_uniforms: &mut SkinUniforms,
    changed_skinned_meshes: &Query<
        (Entity, &ViewVisibility, &SkinnedMesh),
        Or<(
            Changed<ViewVisibility>,
            Changed<SkinnedMesh>,
            AssetChanged<SkinnedMesh>,
        )>,
    >,
    skinned_mesh_inverse_bindposes: &Assets<SkinnedMeshInverseBindposes>,
    changed_transforms: &Query<(Entity, &GlobalTransform), Changed<GlobalTransform>>,
) {
    // If we initialized the skin this frame, we already populated all
    // the joints, so there's no need to populate them again.
    if changed_skinned_meshes.contains(*skin_entity) {
        return;
    }

    // Fetch information about the skin.
    let Some(skin_uniform_info) = skin_uniforms.skin_uniform_info.get(&skin_entity) else {
        return;
    };
    let Some(skinned_mesh_inverse_bindposes) =
        skinned_mesh_inverse_bindposes.get(&skin.inverse_bindposes)
    else {
        return;
    };

    // Calculate and write in the new joint matrices, if they changed this frame.
    for (joint_index, (&joint, skinned_mesh_inverse_bindpose)) in skin
        .joints
        .iter()
        .zip(skinned_mesh_inverse_bindposes.iter())
        .enumerate()
    {
        // Skip if the global transform for this joint didn't change.
        let Ok((_, joint_transform)) = changed_transforms.get(joint) else {
            continue;
        };

        let joint_matrix = joint_transform.affine() * *skinned_mesh_inverse_bindpose;
        let buffer_index = skin_uniform_info.offset() as usize + joint_index;
        // This helper mutates staging/history only; copy the offset before
        // using it so the map lookup does not overlap the mutable borrow.
        if platinum_dirty_skin_enabled() {
            let changed = skin_uniforms.current_staging_buffer[buffer_index] != joint_matrix;
            if changed {
                skin_uniforms.pending_current.mark(buffer_index);
                skin_uniforms.pending_previous.mark(buffer_index);
            }
        }
        skin_uniforms.current_staging_buffer[buffer_index] = joint_matrix;
    }
}

/// Allocates space for a new skin in the buffers, and populates its joints.
fn add_skin(
    skinned_mesh_entity: MainEntity,
    skinned_mesh: &SkinnedMesh,
    skin_uniforms: &mut SkinUniforms,
    skinned_mesh_inverse_bindposes: &Assets<SkinnedMeshInverseBindposes>,
    joints: &Query<&GlobalTransform>,
) {
    // Allocate space for the joints.
    let Some(allocation) = skin_uniforms.allocator.allocate(
        skinned_mesh
            .joints
            .len()
            .div_ceil(JOINTS_PER_ALLOCATION_UNIT as usize) as u32,
    ) else {
        error!(
            "Out of space for skin: {:?}. Tried to allocate space for {:?} joints.",
            skinned_mesh_entity,
            skinned_mesh.joints.len()
        );
        return;
    };

    // Store that allocation.
    let skin_uniform_info = SkinUniformInfo {
        allocation,
        joints: skinned_mesh
            .joints
            .iter()
            .map(|entity| MainEntity::from(*entity))
            .collect(),
    };

    let skinned_mesh_inverse_bindposes =
        skinned_mesh_inverse_bindposes.get(&skinned_mesh.inverse_bindposes);

    for (joint_index, &joint) in skinned_mesh.joints.iter().enumerate() {
        // Calculate the initial joint matrix.
        let skinned_mesh_inverse_bindpose =
            skinned_mesh_inverse_bindposes.and_then(|skinned_mesh_inverse_bindposes| {
                skinned_mesh_inverse_bindposes.get(joint_index)
            });
        let joint_matrix = match (skinned_mesh_inverse_bindpose, joints.get(joint)) {
            (Some(skinned_mesh_inverse_bindpose), Ok(transform)) => {
                transform.affine() * *skinned_mesh_inverse_bindpose
            }
            _ => Mat4::IDENTITY,
        };

        // Write in the new joint matrix, growing the staging buffer if
        // necessary.
        let buffer_index = skin_uniform_info.offset() as usize + joint_index;
        if skin_uniforms.current_staging_buffer.len() < buffer_index + 1 {
            skin_uniforms
                .current_staging_buffer
                .resize(buffer_index + 1, Mat4::IDENTITY);
        }
        skin_uniforms.stage_joint(buffer_index, joint_matrix, true);
    }

    // Record the number of joints.
    skin_uniforms.total_joints += skinned_mesh.joints.len();
    if platinum_skin_extent_enabled() && !skin_uniform_info.joints.is_empty() {
        skin_uniforms.live_joint_end = skin_uniforms.live_joint_end.max(
            skin_uniform_info.offset() as usize + skin_uniform_info.joints.len());
    }

    skin_uniforms
        .skin_uniform_info
        .insert(skinned_mesh_entity, skin_uniform_info);
}

/// Deallocates a skin and removes it from the [`SkinUniforms`].
fn remove_skin(skin_uniforms: &mut SkinUniforms, skinned_mesh_entity: MainEntity) {
    let Some(old_skin_uniform_info) = skin_uniforms.skin_uniform_info.remove(&skinned_mesh_entity)
    else {
        return;
    };

    if platinum_skin_extent_enabled() && !old_skin_uniform_info.joints.is_empty()
        && old_skin_uniform_info.offset() as usize + old_skin_uniform_info.joints.len()
            >= skin_uniforms.live_joint_end
    {
        skin_uniforms.live_joint_end_dirty = true;
    }
    // Free the allocation.
    skin_uniforms
        .allocator
        .free(old_skin_uniform_info.allocation);

    // Update the total number of joints.
    skin_uniforms.total_joints -= old_skin_uniform_info.joints.len();
}

// NOTE: The skinned joints uniform buffer has to be bound at a dynamic offset per
// entity and so cannot currently be batched on WebGL 2.
pub fn no_automatic_skin_batching(
    mut commands: Commands,
    query: Query<Entity, (With<SkinnedMesh>, Without<NoAutomaticBatching>)>,
    render_device: Res<RenderDevice>,
) {
    if !skins_use_uniform_buffers(&render_device.limits()) {
        return;
    }

    for entity in &query {
        commands.entity(entity).try_insert(NoAutomaticBatching);
    }
}

#[cfg(test)]
mod platinum_dirty_joint_tests {
    use super::*;
    #[test]
    fn physical_history_keeps_changes_across_two_swaps() {
        let (mut current, mut previous) = (DirtyJoints::default(), DirtyJoints::default());
        current.mark(5); previous.mark(5);
        mem::swap(&mut current,&mut previous);
        assert_eq!(current.take(20),Some(5..6));
        current.mark(12); previous.mark(12);
        mem::swap(&mut current,&mut previous);
        assert_eq!(current.take(20),Some(5..13));
        mem::swap(&mut current,&mut previous);
        assert_eq!(current.take(20),Some(12..13));
        mem::swap(&mut current,&mut previous);
        assert_eq!(current.take(20),None);
    }
    #[test]
    fn removed_tail_is_clipped_without_invalid_upload() {
        let mut range=DirtyJoints::default();
        range.mark(3); range.mark(80);
        assert_eq!(range.take(20),Some(3..20));
        range.mark(80);
        assert_eq!(range.take(20),None);
    }
}
