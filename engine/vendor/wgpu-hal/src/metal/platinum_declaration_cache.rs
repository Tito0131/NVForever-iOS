//! Pass-local exact read-only resource declarations. A residency set alone
//! does not preserve Metal hazard tracking. Keep the first native declaration
//! and every changed or writable declaration, without widening its masks.
//! A different usage or stage mask for a resource invalidates whole-group
//! receipts, since Metal allows useResource to reconfigure subsequent draws.

use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Declaration {
    pub usage: usize,
    pub stages: usize,
}

#[derive(Debug, Default)]
pub(super) struct DeclarationCache {
    last: HashMap<usize, Declaration>,
    groups: HashSet<u64>,
}

impl DeclarationCache {
    pub fn clear(&mut self) {
        self.last.clear();
        self.groups.clear();
    }

    // IDs are monotonically assigned, never raw bind-group addresses.
    pub fn group_is_current(&self, id: u64) -> bool {
        id != 0 && self.groups.contains(&id)
    }

    pub fn remember_group(&mut self, id: u64) {
        if id != 0 {
            self.groups.insert(id);
        }
    }

    // A native path outside the helper may reconfigure a cached resource.
    // Forget only resources it actually touched, avoiding whole-cache resets
    // for ICBs and index slabs that never appeared in an argument table.
    pub fn invalidate_external_resource(&mut self, resource: usize) {
        if self.last.remove(&resource).is_some() {
            self.groups.clear();
        }
    }

    // Writable or otherwise uncacheable declarations always reach Metal.
    // If any resource's usage changes, previously issued group receipts are
    // no longer sufficient to prove an exact match.
    pub fn needs_declaration(
        &mut self,
        resource: usize,
        declaration: Declaration,
        read_only: bool,
    ) -> bool {
        let previous = self.last.insert(resource, declaration);
        if previous.is_some_and(|old| old != declaration) {
            self.groups.clear();
        }
        !read_only || previous != Some(declaration)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAGMENT_READ: Declaration = Declaration {
        usage: 1,
        stages: 2,
    };
    const VERTEX_READ: Declaration = Declaration {
        usage: 1,
        stages: 1,
    };
    const WRITE: Declaration = Declaration {
        usage: 2,
        stages: 2,
    };

    #[test]
    fn same_read_declaration_never_repeats_but_pass_reset_reissues() {
        let mut cache = DeclarationCache::default();
        assert!(cache.needs_declaration(17, FRAGMENT_READ, true));
        cache.remember_group(1);
        assert!(!cache.needs_declaration(17, FRAGMENT_READ, true));
        assert!(cache.group_is_current(1));
        cache.clear();
        assert!(!cache.group_is_current(1));
        assert!(cache.needs_declaration(17, FRAGMENT_READ, true));
    }

    #[test]
    fn overlapping_masks_reconfigure_and_invalidate_groups() {
        let mut cache = DeclarationCache::default();
        assert!(cache.needs_declaration(17, FRAGMENT_READ, true));
        cache.remember_group(1);
        assert!(cache.needs_declaration(17, VERTEX_READ, true));
        assert!(!cache.group_is_current(1));
        assert!(cache.needs_declaration(17, FRAGMENT_READ, true));
        cache.remember_group(1);
        assert!(cache.needs_declaration(17, WRITE, false));
        assert!(cache.needs_declaration(17, WRITE, false));
        assert!(!cache.group_is_current(1));
        assert!(cache.needs_declaration(17, FRAGMENT_READ, true));
    }

    #[test]
    fn external_native_declarations_invalidate_only_tracked_resources() {
        let mut cache = DeclarationCache::default();
        assert!(cache.needs_declaration(17, FRAGMENT_READ, true));
        cache.remember_group(1);
        cache.invalidate_external_resource(99);
        assert!(cache.group_is_current(1));
        cache.invalidate_external_resource(17);
        assert!(!cache.group_is_current(1));
        assert!(cache.needs_declaration(17, FRAGMENT_READ, true));
    }

    #[test]
    fn distinct_resources_do_not_invalidate_exact_groups() {
        let mut cache = DeclarationCache::default();
        assert!(cache.needs_declaration(17, FRAGMENT_READ, true));
        cache.remember_group(1);
        assert!(cache.needs_declaration(18, WRITE, false));
        assert!(cache.group_is_current(1));
        assert!(!cache.group_is_current(2));
        assert!(!cache.group_is_current(0));
    }
}
