//! Opt-in CPU-side counts of calls encoded through the Metal HAL. Not GPU execution counts.
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::OnceLock;
static ENABLED: OnceLock<bool> = OnceLock::new();
static COUNTS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
pub(super) fn add(index: usize, count: u64) {
    if *ENABLED.get_or_init(|| std::env::var("NVF_IOS_NATIVE_DRAW_COUNTS").as_deref() == Ok("1")) {
        COUNTS[index].fetch_add(count, Relaxed);
    }
}
pub(super) fn snapshot() -> [u64; 8] {
    core::array::from_fn(|i| COUNTS[i].load(Relaxed))
}
