//! Pure scratch policies; also exercised by the pre-compilation host harness.
use std::collections::HashSet;
use std::hash::Hash;

#[derive(Default)]
pub(crate) struct WantedCells {
    key: Option<((i32,i32),i32)>,
    cells: HashSet<(i32,i32)>,
}
impl WantedCells {
    pub(crate) fn refresh(&mut self, centre:(i32,i32), radius:i32, reuse:bool) -> &HashSet<(i32,i32)> {
        let key=(centre,radius);
        if !reuse || self.key!=Some(key) {
            self.cells.clear();
            self.cells.extend((-radius..=radius).flat_map(|dx|(-radius..=radius).map(move |dy|(centre.0+dx,centre.1+dy))));
            self.key=Some(key);
        }
        &self.cells
    }
}

/// Preserve first-seen order and the cheap small-burst path. Switch to hashing
/// only for larger bursts; clear retains allocated storage between updates.
pub(crate) struct UniqueEvents<T> {
    values: Vec<T>,
    seen: HashSet<T>,
}
impl<T> Default for UniqueEvents<T> {
    fn default()->Self { Self{values:Vec::new(),seen:HashSet::new()} }
}
impl<T:Copy+Eq+Hash> UniqueEvents<T> {
    const LINEAR_LIMIT:usize=32;
    pub(crate) fn clear(&mut self) { self.values.clear(); self.seen.clear(); }
    pub(crate) fn push(&mut self,value:T) {
        if self.values.len()<Self::LINEAR_LIMIT {
            if !self.values.contains(&value) { self.values.push(value); }
        } else {
            if self.seen.is_empty() { self.seen.extend(self.values.iter().copied()); }
            if self.seen.insert(value) { self.values.push(value); }
        }
    }
    pub(crate) fn values(&self)->&[T] { &self.values }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wanted_cells_match_legacy_across_moves_radius_changes_and_reset() {
        let mut cache=WantedCells::default();
        for (centre,radius) in [((0,0),0),((0,0),2),((0,0),2),((-3,5),2),((-3,5),1),((0,0),2)] {
            let expected:HashSet<_>=(-radius..=radius).flat_map(|dx|(-radius..=radius).map(move |dy|(centre.0+dx,centre.1+dy))).collect();
            assert_eq!(cache.refresh(centre,radius,true),&expected);
            assert_eq!(cache.refresh(centre,radius,false),&expected);
        }
    }
    #[test]
    fn event_dedup_preserves_order_at_threshold_and_after_clear() {
        let mut events=UniqueEvents::default();
        for i in (0..96).rev() { events.push(i);events.push(i); }
        assert_eq!(events.values(),(0..96).rev().collect::<Vec<_>>().as_slice());
        events.clear();
        assert!(events.values().is_empty());
        for i in [2,1,2,3,1] { events.push(i); }
        assert_eq!(events.values(),&[2,1,3]);
        events.clear();
        for i in 0..32 {events.push(i);}
        events.push(0); events.push(32); events.push(31);
        assert_eq!(events.values(),(0..33).collect::<Vec<_>>().as_slice());
    }
}
