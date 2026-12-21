//! Alternate textures: a record's MODS/MO2S/MO3S/MO4S list, which gives shapes of the
//! model it pairs with (MODL/MOD2/MOD3/MOD4) the textures of a texture set (TXST)
//! instead of their own, so one mesh serves re-skinned variants (a billboard per casino,
//! a rusted terminal). Format and rules: docs/spec-notes/texture-swaps.md.

use crate::fields::{formid_of, global, winner, Fields};
use fnv_esm::{LoadOrder, Schema};
use serde_json::Value;

/// One entry of an alternate-texture list, its texture set resolved.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AltTexture {
    /// The shape's name in the model ("3D Name").
    pub shape: String,
    /// The shape's position among the model's geometry blocks in depth-first order
    /// ("3D Index"; `fnv_nif::scene::geometry_order`).
    pub index: i32,
    /// The TXST (load-order FormID).
    pub texture_set: u32,
    /// The texture set's files in the NIF texture-set slot order (0 diffuse, 1 normal,
    /// 2 glow, 3 height, 4 environment cube, 5 environment mask), as the TXST stores
    /// them (relative to `textures\`; `fnv_vfs::texture_path` makes archive paths);
    /// `None` where the TXST names no file, which keeps the shape's own texture in that
    /// slot [hypothesis, texture-swaps.md §3].
    pub textures: [Option<String>; 6],
}

/// The NIF texture-set slot each TXST texture goes to: TX00 diffuse → 0, TX01 normal →
/// 1, TX02 environment mask → 5, TX03 glow → 2, TX04 height → 3, TX05 environment → 4
/// [documented: the TXST field names (xEdit) and the GECK wiki "Texture Set" map list;
/// nif.xml BSShaderTextureSet slot order; observed: the files' `_m`, `_g`/`_hl` and `_e`
/// suffixes in the masters' TXSTs].
pub const TXST_SLOTS: [([u8; 4], usize); 6] = [(*b"TX00", 0), (*b"TX01", 1), (*b"TX02", 5), (*b"TX03", 2), (*b"TX04", 3), (*b"TX05", 4)];

/// The alternate-texture subrecord that pairs with a model subrecord.
pub fn alt_sub(model_sub: &[u8; 4]) -> Option<&'static [u8; 4]> {
    match model_sub {
        b"MODL" => Some(b"MODS"),
        b"MOD2" => Some(b"MO2S"),
        b"MOD3" => Some(b"MO3S"),
        b"MOD4" => Some(b"MO4S"),
        _ => None,
    }
}

/// A TXST's files in NIF slot order; `None` if the form is not a TXST.
pub fn texture_set(lo: &LoadOrder, schema: &Schema, fid: u32) -> Option<[Option<String>; 6]> {
    let (pi, r) = winner(lo, fid)?;
    if &r.header.sig != b"TXST" {
        return None;
    }
    let f = Fields::new(r, pi, schema).ok()?;
    let mut out: [Option<String>; 6] = Default::default();
    for (sig, slot) in TXST_SLOTS {
        out[slot] = f.string(&sig).map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
    }
    Some(out)
}

/// The record's alternate textures for the model in `model_sub` (MODL, MOD2, …): the
/// entries whose texture set resolves to a TXST. Empty when the record has none.
pub fn alt_textures(lo: &LoadOrder, schema: &Schema, f: &Fields, model_sub: &[u8; 4]) -> Vec<AltTexture> {
    let Some(sub) = alt_sub(model_sub) else { return Vec::new() };
    let Some(Value::Array(list)) = f.get(sub) else { return Vec::new() };
    list.iter()
        .filter_map(|e| {
            let set = global(lo, f.plugin, formid_of(e.get("texture_set")?)?)?;
            Some(AltTexture {
                shape: e.get("shape_name")?.as_str()?.to_string(),
                index: e.get("shape_index")?.as_i64()? as i32,
                texture_set: set,
                textures: texture_set(lo, schema, set)?,
            })
        })
        .collect()
}

/// The alternate textures of the record `fid` for its model in `model_sub`.
pub fn alt_textures_of(lo: &LoadOrder, schema: &Schema, fid: u32, model_sub: &[u8; 4]) -> Vec<AltTexture> {
    let Some((pi, r)) = winner(lo, fid) else { return Vec::new() };
    let Ok(f) = Fields::new(r, pi, schema) else { return Vec::new() };
    alt_textures(lo, schema, &f, model_sub)
}

/// Which shapes an entry applies to, given each shape of the model as its name and its
/// geometry index (`fnv_nif::scene::geometry_order`): the shape at the entry's index,
/// whatever its name; when no shape sits there (index -1 or past the last shape), every
/// shape of the entry's name (without regard to case); otherwise none.
/// [observed: the original draws Jeannie May Crawford's dress (`OutfitPrewarCasualwear2Dirty`
/// MO3S, female `1950stylecasual01\f\outfit.nif`) with the texture set of the entry named
/// `pipboyoff` at index 9, where the model's `UpperBody` is (`pipboyoff` is at 7, listed
/// too), so the index wins over the name; the Vault 87/92/106/112 suits' female lists name
/// `PipboyOn` at their `UpperBody` the same way; the 3D Index is the name's depth-first
/// geometry position in 2,301 of 2,589 entries of the ten masters. Hypothesis: the name
/// is only used when the index finds no shape (the beards' entries carry -1),
/// texture-swaps.md §2]
pub fn targets(entry: &AltTexture, shapes: &[(Option<&str>, usize)]) -> Vec<usize> {
    let at: Vec<usize> = (0..shapes.len()).filter(|&i| entry.index >= 0 && shapes[i].1 == entry.index as usize).collect();
    if !at.is_empty() {
        return at;
    }
    (0..shapes.len()).filter(|&i| shapes[i].0.is_some_and(|n| n.eq_ignore_ascii_case(entry.shape.trim()))).collect()
}

/// Resolve all entries to distinct, unambiguous named shapes, or none.
fn distinct_named_targets(entries: &[AltTexture], shapes: &[(Option<&str>, usize)]) -> Option<Vec<usize>> {
    let mut selected = Vec::with_capacity(entries.len());
    for entry in entries {
        let mut matches = shapes.iter().enumerate().filter(|(_, (name, _))| name.is_some_and(|n| n.eq_ignore_ascii_case(entry.shape.trim())));
        let (i, _) = matches.next()?;
        if matches.next().is_some() || selected.contains(&i) { return None; }
        selected.push(i);
    }
    Some(selected)
}

/// Detect a texture list authored against a uniformly shifted geometry ordering.
/// Every selector must name exactly one shape and have the same nonzero offset;
/// isolated stale names/indices retain the ordinary index-first semantics.
pub fn coherent_named_targets(entries: &[AltTexture], shapes: &[(Option<&str>, usize)]) -> Option<Vec<usize>> {
    if entries.len() < 2 { return None; }
    let selected = distinct_named_targets(entries, shapes)?;
    let mut delta = None;
    for (entry, &i) in entries.iter().zip(&selected) {
        if entry.index < 0 { return None; }
        let difference = i64::from(entry.index) - shapes[i].1 as i64;
        if difference == 0 || delta.is_some_and(|d| d != difference) { return None; }
        delta = Some(difference);
    }
    Some(selected)
}

/// AER14's base first-person STAT authors four distinct parts, with a different
/// texture set on LaserRifle:1. A geometry-order mismatch can otherwise move its
/// regular material onto a unique part. Accept the known selector signature only,
/// and only when every named part is present exactly once in the loaded mesh.
/// A changed or ambiguous modded list keeps the ordinary resolution rules.
pub fn aer14_named_targets(entries: &[AltTexture], shapes: &[(Option<&str>, usize)]) -> Option<Vec<usize>> {
    let authored = [("Object02:0", 1), ("baggies:0", 2), ("LaserRifle:0", 3), ("LaserRifle:1", 4)];
    if entries.len() != authored.len() || !authored.iter().all(|(name, index)| {
        entries.iter().any(|e| e.index == *index && e.shape.eq_ignore_ascii_case(name))
    }) { return None; }
    distinct_named_targets(entries, shapes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(shape: &str, index: i32) -> AltTexture {
        AltTexture { shape: shape.into(), index, texture_set: 1, textures: Default::default() }
    }

    #[test]
    fn uniformly_shifted_weapon_texture_lists_can_follow_their_named_parts() {
        let shapes = [(Some("Object02:0"), 0), (Some("baggies:0"), 1), (Some("LaserRifle:0"), 2), (Some("LaserRifle:1"), 3)];
        let entries = [entry("Object02:0", 1), entry("baggies:0", 2), entry("LaserRifle:0", 3), entry("LaserRifle:1", 4)];
        assert_eq!(coherent_named_targets(&entries, &shapes), Some(vec![0, 1, 2, 3]));
        assert_eq!(coherent_named_targets(&[entry("stale", 0), entry("LaserRifle:1", 3)], &shapes), None);
        assert_eq!(coherent_named_targets(&[entry("Object02:0", 0), entry("LaserRifle:1", 4)], &shapes), None);
        assert_eq!(targets(&entry("baggies:0", 0), &shapes), vec![0], "ordinary index semantics remain intact");
    }

    #[test]
    fn aer14_selectors_keep_their_materials_with_nonuniform_geometry_order() {
        let entries = [entry("Object02:0", 1), entry("baggies:0", 2), entry("LaserRifle:0", 3), entry("LaserRifle:1", 4)];
        let shapes = [(Some("LaserRifle:1"), 0), (Some("Object02:0"), 1), (Some("LaserRifle:0"), 2), (Some("baggies:0"), 3), (Some("other"), 4)];
        assert_eq!(coherent_named_targets(&entries, &shapes), None);
        assert_eq!(aer14_named_targets(&entries, &shapes), Some(vec![1, 3, 2, 0]));
        let mut ambiguous = shapes;
        ambiguous[4].0 = Some("baggies:0");
        assert_eq!(aer14_named_targets(&entries, &ambiguous), None);
        assert_eq!(aer14_named_targets(&entries[..3], &shapes), None);
        assert_eq!(targets(&entries[3], &shapes), vec![4], "ordinary index semantics unchanged");
    }

    #[test]
    fn the_index_decides_and_the_name_only_without_a_shape_there() {
        let shapes = [(Some("arms"), 0), (Some("UpperBody"), 12), (Some("UpperBody"), 13), (None, 14)];
        assert_eq!(targets(&entry("UpperBody", 13), &shapes), vec![2]);
        assert_eq!(targets(&entry("upperbody", 12), &shapes), vec![1]);
        // A stale name: the shape at the index all the same (Jeannie May's dress).
        assert_eq!(targets(&entry("pipboyoff", 12), &shapes), vec![1]);
        assert_eq!(targets(&entry("Arms:0", 0), &shapes), vec![0]);
        // No shape at the index: every shape of the name.
        assert_eq!(targets(&entry("UpperBody", 7), &shapes), vec![1, 2]);
        assert_eq!(targets(&entry("Arms", -1), &shapes), vec![0]);
        assert!(targets(&entry("legs", 30), &shapes).is_empty());
    }
}
