//! Tiny bounded, allocation-free cache index for alternating iOS render resources.
//! Values own their GPU handles; exact resource identities are part of each key.
pub(crate) struct Cache<K, V, const N: usize> {
    slots: [Option<(K, V)>; N],
    next: usize,
}
impl<K, V, const N: usize> Default for Cache<K, V, N> {
    fn default() -> Self {
        Self { slots: core::array::from_fn(|_| None), next: 0 }
    }
}
impl<K: PartialEq, V, const N: usize> Cache<K, V, N> {
    pub(crate) fn get_or_insert(&mut self, key: K, create: impl FnOnce() -> V) -> &V {
        assert!(N > 0);
        let index = if let Some(i) = self.slots.iter().position(|slot| slot.as_ref().is_some_and(|(k, _)| k == &key)) {
            i
        } else {
            let i = self.next;
            self.slots[i] = Some((key, create()));
            self.next = (i + 1) % N;
            i
        };
        &self.slots[index].as_ref().unwrap().1
    }
}
#[cfg(test)]
mod tests {
    use super::Cache;
    #[test]
    fn alternating_resources_hit_and_changes_invalidate() {
        let mut cache = Cache::<(u32,u32),u32,4>::default();
        assert_eq!(*cache.get_or_insert((1,10), || 100),100);
        assert_eq!(*cache.get_or_insert((2,10), || 200),200);
        for _ in 0..100 {
            assert_eq!(*cache.get_or_insert((1,10), || panic!("unexpected miss")),100);
            assert_eq!(*cache.get_or_insert((2,10), || panic!("unexpected miss")),200);
        }
        assert_eq!(*cache.get_or_insert((1,11), || 101),101);
        assert_eq!(*cache.get_or_insert((2,11), || 201),201);
        assert_eq!(*cache.get_or_insert((3,11), || 301),301);
        assert_eq!(*cache.get_or_insert((2,10), || panic!("premature eviction")),200);
        assert_eq!(*cache.get_or_insert((1,10), || 999),999);
    }
}
