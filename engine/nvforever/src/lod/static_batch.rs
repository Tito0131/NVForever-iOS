//! Spatial static batching for baked, render-only object LOD.
//! Never merges across independently fading cells, material/pipeline changes,
//! or local transforms. Keep the original draw on uncertainty. The near-world
//! RefVisual entities and their gameplay mutation paths are not touched.
use super::*;
use bevy::asset::AssetId;

const MAX_VERTICES: usize = 16_384;
const MAX_INDICES: usize = 49_152;
const MAX_PARTS: usize = 8;
const LOOKBACK: usize = 16;

#[cfg(target_os = "ios")]
pub(super) fn enabled() -> bool {
    crate::ios_platform::platinum_gameplay_renderer_enabled()
        && std::env::var_os("NVF_STATIC_LOD_BATCHING").as_deref() != Some(std::ffi::OsStr::new("0"))
}

pub(super) struct Part<'a> {
    pub geometry: Option<Cow<'a, Mesh>>,
    pub original: Option<Handle<Mesh>>,
    pub material: Handle<NifMaterial>,
    pub transform: Transform,
}

#[derive(Clone, Copy)]
struct Bounds { lo: Vec3, hi: Vec3 }
impl Bounds {
    fn union(self, other: Self) -> Self {
        Self { lo: self.lo.min(other.lo), hi: self.hi.max(other.hi) }
    }
    fn bounded(self) -> bool {
        let span = self.hi - self.lo;
        span.is_finite() && span.max_element() <= CELL_SIZE
    }
}

fn bounds(mesh: &Mesh, transform: &Transform) -> Option<Bounds> {
    if mesh.primitive_topology() != PrimitiveTopology::TriangleList { return None; }
    let count = mesh.count_vertices();
    let indices = mesh.indices()?;
    if count == 0 || count > MAX_VERTICES || indices.is_empty()
        || indices.len() > MAX_INDICES || indices.len() % 3 != 0
        || indices.iter().any(|i| i >= count) { return None; }
    let Some(VertexAttributeValues::Float32x3(positions)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else { return None; };
    let mut b = Bounds { lo: Vec3::splat(f32::INFINITY), hi: Vec3::splat(f32::NEG_INFINITY) };
    for &p in positions {
        let p = transform.transform_point(Vec3::from_array(p));
        if !p.is_finite() { return None; }
        b.lo = b.lo.min(p);
        b.hi = b.hi.max(p);
    }
    b.bounded().then_some(b)
}

fn same_layout(a: &Mesh, b: &Mesh) -> bool {
    // Mesh::merge may otherwise accept missing attributes; refuse any mismatch.
    let va = a.count_vertices();
    let vb = b.count_vertices();
    a.attributes().count() == b.attributes().count()
        && a.attributes().zip(b.attributes()).all(|((aa,av),(ba,bv))| {
            aa.id == ba.id && aa.format == ba.format
                && std::mem::discriminant(av) == std::mem::discriminant(bv)
                && av.len() == va && bv.len() == vb
        })
        && a.indices().zip(b.indices()).is_some_and(|(a,b)| std::mem::discriminant(a) == std::mem::discriminant(b))
}

fn eligible_material(m: &NifMaterial) -> bool {
    matches!(m.base.alpha_mode, AlphaMode::Opaque | AlphaMode::Mask(_))
        && m.base.diffuse_transmission == 0.0 && m.base.specular_transmission == 0.0
        && !m.extension.refract && !m.extension.decal && !m.extension.first_person
        && !m.extension.pipboy_screen && m.extension.solid_core.is_none()
        && m.extension.legacy.is_none() && m.extension.facegen_offset.is_none()
}

struct Group<'a> {
    part: Part<'a>,
    members: usize,
}

// Plan the bounded groups without copying their vertex data. Retain every
// original part until the whole merge succeeds, so an unexpected Mesh::merge
// error cannot lose a piece or publish a partially merged batch.
struct Plan<'a> {
    parts: Vec<Part<'a>>,
    bounds: Option<Bounds>,
    vertices: usize,
    indices: usize,
}

#[derive(Default)]
struct Admission {
    inputs: u64,
    geometry_rejected: u64,
    material_rejected: u64,
}

fn combine<'a>(parts: Vec<Part<'a>>, materials: &Assets<NifMaterial>) -> (Vec<Group<'a>>, Admission) {
    let mut admission = Admission { inputs: parts.len() as u64, ..Default::default() };
    let mut plans: Vec<Plan<'a>> = Vec::with_capacity(parts.len());
    // Find nearby plans owned by the exact material asset, even when a block
    // interleaves many atlases. Separate material owners may diverge later.
    let mut by_material: HashMap<AssetId<NifMaterial>, Vec<usize>> = HashMap::new();
    for part in parts {
        let b = part.geometry.as_deref().and_then(|mesh| bounds(mesh, &part.transform));
        let vertices = part.geometry.as_deref().map_or(0, Mesh::count_vertices);
        let indices = part.geometry.as_deref().and_then(Mesh::indices).map_or(0, Indices::len);
        let material = part.material.id();
        let can_merge = materials.get(&part.material).is_some_and(eligible_material);
        if b.is_none() {
            admission.geometry_rejected += 1;
        } else if !can_merge {
            admission.material_rejected += 1;
        }
        let candidate = if let (true, Some(b), Some(mesh)) = (can_merge, b, part.geometry.as_deref()) {
            by_material.get(&material).into_iter().flatten().rev().take(LOOKBACK).find_map(|&index| {
                let g = &plans[index];
                let first = &g.parts[0];
                if g.parts.len() >= MAX_PARTS || first.transform != part.transform { return None; }
                let (Some(gb), Some(old)) = (g.bounds, first.geometry.as_deref()) else { return None; };
                let union = gb.union(b);
                if !union.bounded()
                    || g.vertices.saturating_add(vertices) > MAX_VERTICES
                    || g.indices.saturating_add(indices) > MAX_INDICES
                    || !same_layout(old, mesh) { return None; }
                Some((index, union))
            })
        } else { None };
        if let Some((index, union)) = candidate {
            let g = &mut plans[index];
            g.parts.push(part);
            g.bounds = Some(union);
            g.vertices += vertices;
            g.indices += indices;
        } else {
            if b.is_some() && can_merge {
                by_material.entry(material).or_default().push(plans.len());
            }
            plans.push(Plan { parts: vec![part], bounds: b, vertices, indices });
        }
    }
    let mut groups = Vec::with_capacity(plans.len());
    for plan in plans {
        let members = plan.parts.len();
        if members > 1 {
            // Clone the first mesh once; never clone the growing aggregate.
            let first = &plan.parts[0];
            if let Some(mesh) = first.geometry.as_deref() {
                let mut joined = mesh.clone();
                if plan.parts.iter().skip(1).all(|part| part.geometry.as_deref()
                    .is_some_and(|mesh| joined.merge(mesh).is_ok())) {
                    groups.push(Group {
                        part: Part { geometry: Some(Cow::Owned(joined)), original: None,
                            material: first.material.clone(), transform: first.transform },
                        members,
                    });
                    continue;
                }
            }
        }
        for part in plan.parts {
            groups.push(Group { part, members: 1 });
        }
    }
    (groups, admission)
}

#[cfg(target_os = "ios")]
static TOTALS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];
#[cfg(target_os = "ios")]
pub(crate) fn totals() -> [u64; 4] {
    TOTALS.each_ref().map(|total| total.load(std::sync::atomic::Ordering::Relaxed))
}

#[cfg(target_os = "ios")]
pub(super) fn publish(parts: Vec<Part<'_>>, meshes: &mut Assets<Mesh>, materials: &Assets<NifMaterial>) -> Vec<(Handle<Mesh>, Handle<NifMaterial>, Transform)> {
    let (groups, admission) = combine(parts, materials);
    let mut out = Vec::with_capacity(groups.len());
    let mut avoided = 0u64;
    for g in groups {
        let Part { geometry, original, material, transform } = g.part;
        let handle = match original {
            Some(h) => h,
            None => {
                let Some(geometry) = geometry else { continue; };
                super::add_lod_mesh(meshes, geometry.into_owned(), false)
            }
        };
        avoided += (g.members - 1) as u64;
        out.push((handle, material, transform));
    }
    for (total, value) in TOTALS.iter().zip([avoided, admission.inputs, admission.geometry_rejected, admission.material_rejected]) {
        total.fetch_add(value, std::sync::atomic::Ordering::Relaxed);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn triangle(x: f32) -> Mesh {
        Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[x,0.,0.],[x+1.,0.,0.],[x,1.,0.]])
            .with_inserted_indices(Indices::U32(vec![0,1,2]))
    }
    fn part(mesh: Mesh, material: &Handle<NifMaterial>, transform: Transform) -> Part<'static> {
        Part { geometry: Some(Cow::Owned(mesh)), original: None, material: material.clone(), transform }
    }
    #[test]
    fn nearby_compatible_pieces_merge_preserving_triangles() {
        let mut materials = Assets::default();
        let m = materials.add(nif_material(StandardMaterial::default()));
        let (groups, _) = combine(vec![part(triangle(0.), &m, Transform::IDENTITY), part(triangle(10.), &m, Transform::IDENTITY)], &materials);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].members, 2);
        let mesh = groups[0].part.geometry.as_deref().unwrap();
        assert_eq!(mesh.count_vertices(), 6);
        assert_eq!(mesh.indices().unwrap().iter().collect::<Vec<_>>(), vec![0,1,2,3,4,5]);
        let Some(VertexAttributeValues::Float32x3(p)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else { panic!("positions lost") };
        assert_eq!(p[3], [10.,0.,0.]);
    }
    #[test]
    fn spatial_transform_layout_and_material_differences_stay_separate() {
        let mut materials = Assets::default();
        let m = materials.add(nif_material(StandardMaterial::default()));
        let blend = materials.add(nif_material(StandardMaterial { alpha_mode: AlphaMode::Blend, ..default() }));
        let different = materials.add(nif_material(StandardMaterial { base_color: Color::BLACK, ..default() }));
        let separate_equal = materials.add(nif_material(StandardMaterial::default()));
        for other in [
            part(triangle(CELL_SIZE * 2.), &m, Transform::IDENTITY),
            part(triangle(1.), &m, Transform::from_xyz(1.,0.,0.)),
            part(triangle(1.).with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0f32,0.,1.];3]), &m, Transform::IDENTITY),
            part(triangle(1.), &blend, Transform::IDENTITY),
            part(triangle(1.), &different, Transform::IDENTITY),
            part(triangle(1.), &separate_equal, Transform::IDENTITY),
        ] {
            assert_eq!(combine(vec![part(triangle(0.), &m, Transform::IDENTITY), other], &materials).0.len(), 2);
        }
    }
    #[test]
    fn cutout_lod_with_the_same_material_can_batch() {
        let mut materials = Assets::default();
        let m = materials.add(nif_material(StandardMaterial { alpha_mode: AlphaMode::Mask(0.5), ..default() }));
        let (groups, _) = combine(vec![part(triangle(0.), &m, Transform::IDENTITY), part(triangle(10.), &m, Transform::IDENTITY)], &materials);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].members, 2);
    }

    #[test]
    fn group_member_cap_preserves_all_triangles() {
        let mut materials = Assets::default();
        let m = materials.add(nif_material(StandardMaterial::default()));
        let parts = (0..MAX_PARTS+1).map(|i| part(triangle(i as f32), &m, Transform::IDENTITY)).collect();
        let (groups, _) = combine(parts, &materials);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups.iter().map(|g| g.members).sum::<usize>(), MAX_PARTS+1);
    }

    #[test]
    fn unrelated_materials_do_not_evict_a_compatible_spatial_plan() {
        let mut materials = Assets::default();
        let shared = materials.add(nif_material(StandardMaterial::default()));
        let mut parts = vec![part(triangle(0.), &shared, Transform::IDENTITY)];
        for _ in 0..=LOOKBACK {
            let unrelated = materials.add(nif_material(StandardMaterial::default()));
            parts.push(part(triangle(1.), &unrelated, Transform::IDENTITY));
        }
        parts.push(part(triangle(2.), &shared, Transform::IDENTITY));
        let (groups, admission) = combine(parts, &materials);
        assert_eq!(admission.inputs, (LOOKBACK + 3) as u64);
        assert_eq!(groups[0].members, 2);
        assert_eq!(groups.len(), LOOKBACK + 2);
    }
}
