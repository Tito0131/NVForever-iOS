//! Low-cost iOS-only per-frame timers for the gameplay crate. No strings, heap
//! allocation, locks or IO in the timing paths. The engine drains these after
//! the preceding main schedule completes; overlapping system time is not CPU time.
use std::sync::atomic::{AtomicU64,Ordering::Relaxed};
use std::time::Instant;
pub const NAMES:[&str;12]=[
    "menu_open", "menu_model_refresh", "menu_commands", "menu_draw",
    "pipboy_items_draw", "inventory_tiles_early", "inventory_tiles_late", "legacy_tile_input",
    "ui_pointer_focus", "physics_stream", "player_physics", "script_runtime",
];
pub const COUNT:usize=NAMES.len();
static SUM:[AtomicU64;COUNT]=[const {AtomicU64::new(0)};COUNT];
static CALLS:[AtomicU64;COUNT]=[const {AtomicU64::new(0)};COUNT];
pub struct Span { index:usize, start:Instant }
pub fn span(index:usize)->Span {Span{index,start:Instant::now()}}
impl Drop for Span {fn drop(&mut self){SUM[self.index].fetch_add(self.start.elapsed().as_micros() as u64,Relaxed);CALLS[self.index].fetch_add(1,Relaxed);}}
pub fn take_frame()->[(u64,u64);COUNT] {std::array::from_fn(|i|(SUM[i].swap(0,Relaxed),CALLS[i].swap(0,Relaxed)))}
