//! Bounded iOS performance telemetry. Main and render frame IDs are carried through
//! extraction; measurements are wall times, not exclusive CPU or inferred GPU time.
use bevy::prelude::*;
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderSystems};
use std::sync::{Mutex, atomic::{AtomicBool, AtomicU64, Ordering::Relaxed}};
use std::time::Instant;
use std::fmt::Write as _;

const LIMITS: [u64; 23] = [500,1000,2000,3000,4000,5000,6000,8000,10000,12000,14000,16000,16667,20000,25000,33333,50000,66667,100000,150000,250000,500000,1000000];
const NAMES: [&str; 43] = [
    "frame_interval", "main_schedule", "extract_handoff_including_wait", "limiter_actual_sleep",
    "input_segment", "physics_segment", "activation_segment", "scripts_segment", "ui_segment", "sync_segment",
    "render_schedule", "render_extract_commands", "render_assets_meshes", "render_views",
    "render_queue_sort", "render_prepare_resources", "render_submit_present", "render_cleanup",
    "world_stream", "waiting_actor_spawn", "npc_ai_drive", "npc_animation", "player_rig", "particle_geometry",
    "diagnostics_collect", "render_window_prepare",
    "menu_open", "menu_model_refresh", "menu_commands", "menu_draw", "pipboy_items_draw",
    "inventory_tiles_early", "inventory_tiles_late", "legacy_tile_input", "ui_pointer_focus",
    "physics_stream", "player_physics", "script_runtime",
    "gpu_queue_completion_notification_delay", "gpu_render_bracket",
    "render_world_return_including_executor", "ecs_render_extract", "render_world_send",
];
const N: usize = NAMES.len();
const ENGINE_BASE:usize=18;
const PLAY_BASE:usize=26;
static ENGINE_WORK:[AtomicU64;6]=[const {AtomicU64::new(0)};6];
#[derive(Clone, Copy)]
struct Histogram { count:u64, sum:u64, max:u64, bins:[u64;24] }
impl Histogram {
    const fn new()->Self { Self { count:0,sum:0,max:0,bins:[0;24] } }
    fn add(&mut self, us:u64) {
        self.count+=1; self.sum=self.sum.saturating_add(us); self.max=self.max.max(us);
        let i=LIMITS.partition_point(|&limit| limit<us); self.bins[i]+=1;
    }
    fn percentile_bound(&self, numerator:u64)->u64 {
        let rank=self.count.saturating_mul(numerator).div_ceil(100).max(1);
        let mut n=0;
        for (i,b) in self.bins.iter().enumerate() { n+=*b; if n>=rank { return LIMITS.get(i).copied().unwrap_or(self.max).min(self.max); } }
        0
    }
}
#[derive(Clone,Copy)]
struct MainSpike { id:u64, interval:u64, main:Option<u64>, handoff:u64, handoff_parts:[u64;3], limiter:u64, phases:[u64;6], systems:[u64;18], state:Option<nvf_play::PlayState>, menu:&'static str, pip_tab:Option<usize> }
#[derive(Clone,Copy)]
struct RenderSpike { id:u64, total:u64, phases:[u64;7], window:u64, acquire:u64, present:u64 }
struct Window { metrics:[Histogram;N], main:[Option<MainSpike>;8], render:[Option<RenderSpike>;8] }
impl Window { const fn new()->Self { Self {metrics:[Histogram::new();N],main:[None;8],render:[None;8]} } }
static DATA:Mutex<Window>=Mutex::new(Window::new());
static MISSED:AtomicU64=AtomicU64::new(0);
static HANDOFF:AtomicU64=AtomicU64::new(0);
static LIMITER:AtomicU64=AtomicU64::new(0);
static HANDOFF_PARTS:[AtomicU64;3]=[const{AtomicU64::new(0)};3];
static DEVICE_FEATURES:AtomicU64=AtomicU64::new(0);
static DEVICE_SEEN:AtomicU64=AtomicU64::new(0);
static QUEUE_PENDING:AtomicBool=AtomicBool::new(false);
static QUEUE_ISSUED_FRAME:AtomicU64=AtomicU64::new(0);
static QUEUE_COMPLETED_FRAME:AtomicU64=AtomicU64::new(0);
static PIPELINE_TOTAL:AtomicU64=AtomicU64::new(0);
static PIPELINE_WAITING:AtomicU64=AtomicU64::new(0);
static PIPELINE_FRAME:AtomicU64=AtomicU64::new(0);
pub(crate) const WORLD_STREAM:usize=18;
pub(crate) const WAITING_ACTORS:usize=19;
pub(crate) const NPC_AI:usize=20;
pub(crate) const NPC_ANIMATION:usize=21;
pub(crate) const PLAYER_RIG:usize=22;
pub(crate) const PARTICLES:usize=23;
fn micros(d:std::time::Duration)->u64 { d.as_micros().min(u128::from(u64::MAX)) as u64 }
pub(crate) fn record(index:usize,us:u64) {
    if let Ok(mut d)=DATA.try_lock() { d.metrics[index].add(us); }
    else { MISSED.fetch_add(1,Relaxed); }
}
pub(crate) struct Span { index:usize, at:Instant }
pub(crate) fn span(index:usize)->Span { Span {index,at:Instant::now()} }
impl Drop for Span { fn drop(&mut self) {
    let us=micros(self.at.elapsed());
    if (ENGINE_BASE..ENGINE_BASE+ENGINE_WORK.len()).contains(&self.index) { ENGINE_WORK[self.index-ENGINE_BASE].fetch_add(us,Relaxed); }
    record(self.index,us);
} }
pub(crate) fn handoff(at:Instant) {
    let us=micros(at.elapsed()); HANDOFF.store(us,Relaxed); record(2,us);
    let parts=bevy::render::pipelined_rendering::mojave_handoff_phases_us();
    for (i,us) in parts.into_iter().enumerate(){HANDOFF_PARTS[i].store(us,Relaxed);record(40+i,us);}
}
pub(crate) fn limiter(at:Instant) {let us=micros(at.elapsed()); LIMITER.store(us,Relaxed); record(3,us);}
pub(crate) fn phase(index:usize,us:u64) {record(4+index,us);}
fn keep_peak<T:Copy>(slots:&mut [Option<T>;8], item:T, score:impl Fn(T)->u64) {
    if let Some(slot)=slots.iter_mut().find(|s|s.is_none()) { *slot=Some(item); return; }
    if let Some(slot)=slots.iter_mut().min_by_key(|s|s.as_ref().map_or(0,|old|score(*old))) {
        if slot.as_ref().is_none_or(|old| score(item)>score(*old)) { *slot=Some(item); }
    }
}
#[derive(Resource,Default)]
struct MainTrace {id:u64,start:Option<Instant>,wall:Option<u64>,phases:[u64;6],state:Option<nvf_play::PlayState>,menu:&'static str,pip_tab:Option<usize>}
fn main_begin(mut trace:ResMut<MainTrace>) {
    let now=Instant::now();
    let handoff=HANDOFF.swap(0,Relaxed);
    let limiter=LIMITER.swap(0,Relaxed);
    let handoff_parts=std::array::from_fn(|i|HANDOFF_PARTS[i].swap(0,Relaxed));
    let engine:[u64;6]=std::array::from_fn(|i|ENGINE_WORK[i].swap(0,Relaxed));
    let gameplay=nvf_play::ios_diagnostics::take_frame();
    let systems=std::array::from_fn(|i|if i<engine.len(){engine[i]}else{gameplay[i-engine.len()].0});
    if let Some(at)=trace.start {
        let interval=micros(now.saturating_duration_since(at));
        if interval<=3_000_000 {
            if let Ok(mut w)=DATA.try_lock(){
                w.metrics[0].add(interval);
                for (i,(us,calls)) in gameplay.into_iter().enumerate(){if calls>0 {w.metrics[PLAY_BASE+i].add(us);}}
                if interval>25_000 {
                    let spike=MainSpike{id:trace.id,interval,main:trace.wall,handoff,handoff_parts,limiter,phases:trace.phases,systems,state:trace.state,menu:trace.menu,pip_tab:trace.pip_tab};
                    keep_peak(&mut w.main,spike,|s|s.interval);
                }
            } else {MISSED.fetch_add(1,Relaxed);}
        }
    }
    trace.id=trace.id.wrapping_add(1);trace.start=Some(now);trace.wall=None;trace.phases=[0;6];trace.state=None;trace.menu="none";trace.pip_tab=None;
}
fn main_end(mut trace:ResMut<MainTrace>, phases:Res<super::PhaseMeter>, state:Option<Res<State<nvf_play::PlayState>>>,
    (active,pip,wait,terminal,pause):(Option<Res<nvf_play::menu::ActiveMenu>>,Option<Res<nvf_play::pipboy::PipBoy>>,Option<Res<nvf_play::wait::WaitMenu>>,Option<Res<nvf_play::terminal::TerminalScreen>>,Option<Res<nvf_play::pause::Paused>>)) {
    trace.wall=trace.start.map(|t|micros(t.elapsed()));
    trace.phases=phases.frame_us;trace.state=state.as_deref().map(|s|*s.get());
    trace.menu=if pause.as_ref().is_some_and(|p|p.0){"pause"}
        else if wait.as_ref().is_some_and(|w|w.is_open()){"wait_sleep"}
        else if terminal.as_ref().is_some_and(|t|t.0.is_some()){"terminal"}
        else if let Some(p)=pip.as_ref().filter(|p|p.phase==nvf_play::pipboy::Phase::Up) {
            trace.pip_tab=Some(p.tab());
            match p.page {nvf_play::pipboy::Page::Items=>"pipboy_items",nvf_play::pipboy::Page::Stats=>"pipboy_stats",nvf_play::pipboy::Page::Data=>"pipboy_data"}
        } else if let Some(m)=active.as_ref().and_then(|a|a.0.as_ref()) {
            match m.mode {nvf_play::menu::model::Mode::Inventory=>"inventory",nvf_play::menu::model::Mode::Container(_)=>"container",nvf_play::menu::model::Mode::Barter(_)=>"barter"}
        } else {"other_or_none"};
    if let Some(us)=trace.wall {record(1,us);}
}
#[derive(Resource,Clone,Copy,Default)]
struct FrameTag(u64);
fn tag_frame(mut tag:ResMut<FrameTag>, main:Extract<Res<MainTrace>>) {tag.0=main.id;}

#[derive(Resource,Default)]
struct RenderTrace {
    start:Option<Instant>, last:Option<Instant>, phases:[u64;7],
    window_start:Option<Instant>, window_us:u64, swap_before:(u64,u64,u64,u64),
}
fn render_begin(mut trace:ResMut<RenderTrace>) {
    let now=Instant::now();*trace=RenderTrace{start:Some(now),last:Some(now),swap_before:bevy::render::view::SWAPCHAIN_WAITS.totals(),..default()};
}
fn render_phase<const I:usize>(mut trace:ResMut<RenderTrace>) {
    let now=Instant::now();
    if let Some(at)=trace.last.replace(now) {let us=micros(now.saturating_duration_since(at));trace.phases[I]=us;record(11+I,us);}
}
fn window_begin(mut trace:ResMut<RenderTrace>){trace.window_start=Some(Instant::now());}
fn window_end(mut trace:ResMut<RenderTrace>){if let Some(at)=trace.window_start.take(){trace.window_us=micros(at.elapsed());record(25,trace.window_us);}}
fn render_end(mut trace:ResMut<RenderTrace>, tag:Option<Res<FrameTag>>, device:Option<Res<bevy::render::renderer::RenderDevice>>, queue:Option<Res<bevy::render::renderer::RenderQueue>>, cache:Option<Res<bevy::render::render_resource::PipelineCache>>) {
    let now=Instant::now();
    if let Some(at)=trace.last.take(){trace.phases[6]=micros(now.saturating_duration_since(at));record(17,trace.phases[6]);}
    if let Some(at)=trace.start.take(){
        let total=micros(now.saturating_duration_since(at));record(10,total);
        if total>20_000 {
            let after=bevy::render::view::SWAPCHAIN_WAITS.totals();
            let spike=RenderSpike{id:tag.as_ref().map_or(0,|v|v.0),total,phases:trace.phases,window:trace.window_us,
                acquire:after.2.saturating_sub(trace.swap_before.2)/1000,present:after.0.saturating_sub(trace.swap_before.0)/1000};
            if let Ok(mut w)=DATA.try_lock(){keep_peak(&mut w.render,spike,|s|s.total);}
            else {MISSED.fetch_add(1,Relaxed);}
        }
    }
    if let (Some(tag),Some(cache))=(tag.as_ref(),cache) {
        if tag.0%30==0 || PIPELINE_FRAME.load(Relaxed)==0 {
            PIPELINE_TOTAL.store(cache.pipelines().count() as u64,Relaxed);
            PIPELINE_WAITING.store(cache.waiting_pipelines().count() as u64,Relaxed);
            PIPELINE_FRAME.store(tag.0,Relaxed);
        }
    }
    // Sample a single outstanding queue completion notification every 30 frames.
    // Do not poll, block, flush or wait for the GPU. This is a notification-delay
    // observation, NOT a GPU execution timestamp; driver callback delivery may be late.
    if let (Some(tag),Some(queue))=(tag,queue) {
        let id=tag.0;
        if id>0 && id%30==0 && !QUEUE_PENDING.swap(true,Relaxed) {
            let started=Instant::now();QUEUE_ISSUED_FRAME.store(id,Relaxed);
            queue.on_submitted_work_done(move || {
                record(38,micros(started.elapsed()));QUEUE_COMPLETED_FRAME.store(id,Relaxed);QUEUE_PENDING.store(false,Relaxed);
            });
        }
    }
    if let Some(device)=device {
        let f=device.features();
        let bits=u64::from(f.contains(wgpu::Features::TIMESTAMP_QUERY))
            | (u64::from(f.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS))<<1)
            | (u64::from(f.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES))<<2)
            | (u64::from(f.contains(wgpu::Features::PIPELINE_STATISTICS_QUERY))<<3);
        DEVICE_FEATURES.store(bits,Relaxed);DEVICE_SEEN.store(1,Relaxed);
    }
}
// TIMESTAMP_QUERY permits pass-descriptor writes even without the optional
// encoder/inside-pass features. Bracket the graph's GPU submissions on the
// same queue, once per 60 frames, with two timestamp-only compute passes.
// This measures GPU timeline elapsed (including gaps), NOT GPU busy utilization.
// One reusable readback slot; never force a poll, wait, or allocate per frame.
static GPU_BRACKET_FRAME:AtomicU64=AtomicU64::new(0);
static GPU_BRACKET_VALID:AtomicU64=AtomicU64::new(0);
static GPU_BRACKET_INVALID:AtomicU64=AtomicU64::new(0);
static GPU_BRACKET_PENDING:AtomicBool=AtomicBool::new(false);
static GPU_BRACKET_DISABLED:AtomicBool=AtomicBool::new(false);
struct GpuSlot {
    queries:wgpu::QuerySet, resolve:wgpu::Buffer, read:wgpu::Buffer,
    status:std::sync::Arc<std::sync::atomic::AtomicU8>,
    id:u64, period:f32,
}
#[derive(Resource,Default)]
struct GpuBracket {slot:Option<GpuSlot>,active:bool,disabled:bool}
fn gpu_bracket_begin(mut p:ResMut<GpuBracket>, tag:Res<FrameTag>,
    device:Res<bevy::render::renderer::RenderDevice>,queue:Res<bevy::render::renderer::RenderQueue>) {
    p.active=false;
    if p.disabled || !device.features().contains(wgpu::Features::TIMESTAMP_QUERY){return;}
    if let Some(slot)=p.slot.as_ref() {
        let status=slot.status.load(std::sync::atomic::Ordering::Acquire);
        if status==1 {return;}
        if status==2 {
            let interval=slot.read.get_mapped_range(..).ok().and_then(|data|{
                let a=u64::from_le_bytes(data.get(0..8)?.try_into().ok()?);
                let b=u64::from_le_bytes(data.get(8..16)?.try_into().ok()?);
                // Preserve raw evidence, not just the count of rejected samples.
                if GPU_BRACKET_VALID.load(Relaxed)==0 && GPU_BRACKET_INVALID.load(Relaxed)<3 {
                    bevy::log::info!("mojave gpu timestamp raw start={a} end={b} period_ns={}",slot.period);
                }
                let ticks=b.checked_sub(a)?;
                let us=ticks as f64*f64::from(slot.period)/1000.0;
                (a>0 && ticks>0 && us.is_finite() && us<=3_000_000.0).then_some(us as u64)
            });
            slot.read.unmap();
            if let Some(us)=interval {record(39,us);GPU_BRACKET_VALID.fetch_add(1,Relaxed);GPU_BRACKET_FRAME.store(slot.id,Relaxed);}
            else {GPU_BRACKET_INVALID.fetch_add(1,Relaxed);}
            slot.status.store(0,Relaxed);GPU_BRACKET_PENDING.store(false,Relaxed);
            if GPU_BRACKET_VALID.load(Relaxed)==0 && GPU_BRACKET_INVALID.load(Relaxed)>=3 {
                p.disabled=true;GPU_BRACKET_DISABLED.store(true,Relaxed);return;
            }
        } else if status==3 {
            GPU_BRACKET_INVALID.fetch_add(1,Relaxed);GPU_BRACKET_PENDING.store(false,Relaxed);
            p.disabled=true;GPU_BRACKET_DISABLED.store(true,Relaxed);return;
        }
    }
    if tag.0==0 || tag.0%60!=0 {return;}
    let raw=device.wgpu_device();
    let slot=p.slot.get_or_insert_with(||GpuSlot {
        queries:raw.create_query_set(&wgpu::QuerySetDescriptor{label:Some("mojave GPU bracket"),ty:wgpu::QueryType::Timestamp,count:2}),
        resolve:raw.create_buffer(&wgpu::BufferDescriptor{label:Some("mojave timestamp resolve"),size:16,usage:wgpu::BufferUsages::QUERY_RESOLVE|wgpu::BufferUsages::COPY_SRC,mapped_at_creation:false}),
        read:raw.create_buffer(&wgpu::BufferDescriptor{label:Some("mojave timestamp read"),size:16,usage:wgpu::BufferUsages::COPY_DST|wgpu::BufferUsages::MAP_READ,mapped_at_creation:false}),
        status:std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0)),id:0,period:queue.get_timestamp_period(),
    });
    slot.id=tag.0;
    let mut encoder=raw.create_command_encoder(&wgpu::CommandEncoderDescriptor{label:Some("mojave GPU bracket start")});
    {let _pass=encoder.begin_compute_pass(&wgpu::ComputePassDescriptor{label:Some("mojave GPU start"),timestamp_writes:Some(wgpu::ComputePassTimestampWrites{query_set:&slot.queries,beginning_of_pass_write_index:Some(0),end_of_pass_write_index:None}),..Default::default()});}
    queue.submit([encoder.finish()]);
    p.active=true;
}
fn gpu_bracket_end(mut p:ResMut<GpuBracket>,
    device:Res<bevy::render::renderer::RenderDevice>,queue:Res<bevy::render::renderer::RenderQueue>) {
    if !std::mem::take(&mut p.active){return;}
    let Some(slot)=p.slot.as_ref() else{return;};
    let mut encoder=device.wgpu_device().create_command_encoder(&wgpu::CommandEncoderDescriptor{label:Some("mojave GPU bracket end")});
    {let _pass=encoder.begin_compute_pass(&wgpu::ComputePassDescriptor{label:Some("mojave GPU end"),timestamp_writes:Some(wgpu::ComputePassTimestampWrites{query_set:&slot.queries,beginning_of_pass_write_index:None,end_of_pass_write_index:Some(1)}),..Default::default()});}
    encoder.resolve_query_set(&slot.queries,0..2,&slot.resolve,0);
    encoder.copy_buffer_to_buffer(&slot.resolve,0,&slot.read,0,16);
    queue.submit([encoder.finish()]);
    slot.status.store(1,Relaxed);GPU_BRACKET_PENDING.store(true,Relaxed);
    let status=slot.status.clone();
    slot.read.slice(..).map_async(wgpu::MapMode::Read,move|result|status.store(if result.is_ok(){2}else{3},std::sync::atomic::Ordering::Release));
}
pub(super) fn install(app:&mut App) {
    app.init_resource::<MainTrace>()
        .add_systems(First,main_begin.before(bevy::time::TimeSystems))
        .add_systems(Last,main_end.after(super::sample_performance).before(crate::frame_pace::cap_rate));
    if let Some(render)=app.get_sub_app_mut(RenderApp) {
        render.init_resource::<RenderTrace>().init_resource::<FrameTag>().init_resource::<GpuBracket>().add_systems(ExtractSchedule,tag_frame)
            .add_systems(Render,(gpu_bracket_begin.before(bevy::render::renderer::render_system),gpu_bracket_end.after(bevy::render::renderer::render_system)).in_set(RenderSystems::Render))
            .add_systems(Render,(
                render_begin.before(RenderSystems::ExtractCommands),
                render_phase::<0>.after(RenderSystems::ExtractCommands).before(RenderSystems::PrepareAssets),
                render_phase::<1>.after(RenderSystems::PrepareMeshes).before(RenderSystems::CreateViews),
                render_phase::<2>.after(RenderSystems::PrepareViews).before(RenderSystems::Queue),
                render_phase::<3>.after(RenderSystems::PhaseSort).before(RenderSystems::Prepare),
                render_phase::<4>.after(RenderSystems::Prepare).before(RenderSystems::Render),
                render_phase::<5>.after(RenderSystems::Render).before(RenderSystems::Cleanup),
                render_end.after(RenderSystems::PostCleanup),
            ).chain())
            .add_systems(Render,(window_begin.before(bevy::render::view::prepare_windows),window_end.after(bevy::render::view::prepare_windows)).in_set(RenderSystems::PrepareViews));
    }
}
pub(super) fn report(line:&mut String, previous_swap:&mut Option<(u64,u64,u64,u64)>) {
    let Ok(mut w)=DATA.try_lock() else {let _=writeln!(line,"profile_window unavailable=contended");return;};
    let mut snapshot=std::mem::replace(&mut *w,Window::new());
    drop(w);
    let w=&mut snapshot;
    // Release the lock before formatting so render and worker systems never wait on report construction.
    let missed=MISSED.swap(0,Relaxed);
    let _=writeln!(line,"profile_schema=3 units=us percentile=histogram_upper_bound missed_records={missed} wall_spans_overlap=true");
    let _=writeln!(line,"gpu_timestamp_features device_seen={} query={} encoder={} pass={} pipeline_statistics={}",
        DEVICE_SEEN.load(Relaxed),DEVICE_FEATURES.load(Relaxed)&1!=0,DEVICE_FEATURES.load(Relaxed)&2!=0,DEVICE_FEATURES.load(Relaxed)&4!=0,DEVICE_FEATURES.load(Relaxed)&8!=0);
    let _=writeln!(line,"gpu_queue_probe pending={} issued_main_id={} completed_main_id={} meaning=callback_delay_not_gpu_execution",QUEUE_PENDING.load(Relaxed),QUEUE_ISSUED_FRAME.load(Relaxed),QUEUE_COMPLETED_FRAME.load(Relaxed));
    let _=writeln!(line,"gpu_bracket last_main_id={} valid_total={} invalid_total={} pending={} meaning=gpu_timeline_elapsed_including_gaps",GPU_BRACKET_FRAME.load(Relaxed),GPU_BRACKET_VALID.load(Relaxed),GPU_BRACKET_INVALID.load(Relaxed),GPU_BRACKET_PENDING.load(Relaxed));
    let native=wgpu::hal::metal::platinum_gpu_totals();
    for (name,row) in ["render_graph","late_copy"].into_iter().zip(native) {
        let _=writeln!(line,"native_metal_gpu kind={name} tagged_submits={} sampled_submits={} valid_cb={} invalid_cb={} sum_us={} max_us={} skipped_cb={} pending_cb={} mean_us={:?} meaning=command_buffer_execution_not_frame_gpu_time",
            row[0],row[1],row[2],row[3],row[4],row[5],row[6],row[7],row[4].checked_div(row[2]));
    }
    let (late_copies,late_misses)=bevy::render::view::mojave_late_present_totals();
    let _=writeln!(line,"late_present copied_total={late_copies} acquire_or_size_misses_total={late_misses} gpu_bracket_disabled={}",GPU_BRACKET_DISABLED.load(Relaxed));
    let _=writeln!(line,"pipeline_cache sample_main_id={} total={} waiting={}",PIPELINE_FRAME.load(Relaxed),PIPELINE_TOTAL.load(Relaxed),PIPELINE_WAITING.load(Relaxed));
    let _=writeln!(line,"render_stall_stage_order={:?}",&NAMES[11..18]);
    for (name,h) in NAMES.iter().zip(w.metrics.iter().copied()) {
        if h.count==0 {continue;}
        let _=writeln!(line,"profile_span {name} count={} mean_us={} p50_bound_us={} p95_bound_us={} p99_bound_us={} max_us={}",h.count,h.sum/h.count,h.percentile_bound(50),h.percentile_bound(95),h.percentile_bound(99),h.max);
    }
    // Rank like measurements separately. A p95 bound is not a CPU attribution;
    // repeated/nested worker spans can overlap and notification delays are not GPU execution.
    for (group,range) in [("gameplay_work",18..24),("menu_physics_script",26..38),("render_stages",11..18),("frame_waits",2..4)] {
        let mut ranked:Vec<usize>=range.filter(|&i|w.metrics[i].count>0).collect();
        ranked.sort_unstable_by_key(|&i|std::cmp::Reverse(w.metrics[i].percentile_bound(95)));
        for (rank,i) in ranked.into_iter().take(5).enumerate() {
            let h=w.metrics[i];
            let _=writeln!(line,"profile_rank group={group} rank={} span={} p95_bound_us={} mean_us={} max_us={} samples={} meaning=wall_time_not_exclusive_cost",rank+1,NAMES[i],h.percentile_bound(95),h.sum/h.count,h.max,h.count);
        }
    }
    w.main.sort_unstable_by_key(|s|std::cmp::Reverse(s.map_or(0,|x|x.interval)));
    let _=writeln!(line,"handoff_parts_order=[render_world_return_including_executor,ecs_render_extract,render_world_send]");
    let _=writeln!(line,"main_stall_system_order={:?} + {:?}",&NAMES[ENGINE_BASE..ENGINE_BASE+6],nvf_play::ios_diagnostics::NAMES);
    for x in w.main.iter().copied().flatten(){
        let residual=x.main.map(|m|x.interval.saturating_sub(m.saturating_add(x.handoff).saturating_add(x.limiter)));
        let _=writeln!(line,"main_stall id={} state={:?} menu={} pip_tab={:?} interval_us={} main_us={:?} handoff_us={} handoff_parts_us={:?} cap_sleep_us={} residual_unattributed_us={:?} update_us={:?} system_us={:?}",x.id,x.state,x.menu,x.pip_tab,x.interval,x.main,x.handoff,x.handoff_parts,x.limiter,residual,x.phases,x.systems);
    }
    w.render.sort_unstable_by_key(|s|std::cmp::Reverse(s.map_or(0,|x|x.total)));
    for x in w.render.iter().copied().flatten(){
        let _=writeln!(line,"render_stall main_id={} render_us={} stage_us={:?} window_prepare_us={} acquire_call_us={} present_call_us={}",x.id,x.total,x.phases,x.window,x.acquire,x.present);
    }
    let now=bevy::render::view::SWAPCHAIN_WAITS.totals();
    if let Some(before)=previous_swap.replace(now){
        let p=now.1.saturating_sub(before.1);let a=now.3.saturating_sub(before.3);
        let _=writeln!(line,"drawable_calls present_count={p} present_mean_us={:?} acquire_count={a} acquire_mean_us={:?}",(p>0).then(||now.0.saturating_sub(before.0)/p/1000),(a>0).then(||now.2.saturating_sub(before.2)/a/1000));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn histogram_and_peaks_are_bounded() {
        let mut h=Histogram::new();for n in 1..=100 {h.add(n*1000);}
        assert_eq!(h.count,100);assert_eq!(h.max,100_000);
        assert!(h.percentile_bound(95)>=95_000);assert_eq!(h.percentile_bound(99),100_000);
        let mut top=[None;8];for n in 0..100 {keep_peak(&mut top,n,|x|x);}
        assert_eq!(top.into_iter().flatten().min(),Some(92));
    }
}
