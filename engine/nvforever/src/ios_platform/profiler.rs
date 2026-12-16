//! Bounded iOS performance telemetry. Main and render frame IDs are carried through
//! extraction; measurements are wall times, not exclusive CPU or inferred GPU time.
use bevy::prelude::*;
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderSystems};
use std::sync::{Mutex, atomic::{AtomicBool, AtomicU64, Ordering::Relaxed}};
use std::time::Instant;
use std::fmt::Write as _;

const LIMITS: [u64; 23] = [500,1000,2000,3000,4000,5000,6000,8000,10000,12000,14000,16000,16667,20000,25000,33333,50000,66667,100000,150000,250000,500000,1000000];
const NAMES: [&str; 44] = [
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
    "returned_render_world_update",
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
struct MainSpike { id:u64, interval:u64, main:Option<u64>, handoff:u64, handoff_parts:[u64;3], returned_render_update:u64, limiter:u64, phases:[u64;6], systems:[u64;18], state:Option<nvf_play::PlayState>, menu:&'static str, pip_tab:Option<usize> }
#[derive(Clone,Copy)]
struct RenderSpike { id:u64, total:u64, phases:[u64;7], window:u64, acquire:u64, present:u64 }
struct Window { metrics:[Histogram;N], main:[Option<MainSpike>;8], render:[Option<RenderSpike>;8] }
impl Window { const fn new()->Self { Self {metrics:[Histogram::new();N],main:[None;8],render:[None;8]} } }
static DATA:Mutex<Window>=Mutex::new(Window::new());
static MISSED:AtomicU64=AtomicU64::new(0);
static HANDOFF:AtomicU64=AtomicU64::new(0);
static LIMITER:AtomicU64=AtomicU64::new(0);
static HANDOFF_PARTS:[AtomicU64;3]=[const{AtomicU64::new(0)};3];
static RETURN_READY:AtomicU64=AtomicU64::new(0);
static RETURN_WAIT:AtomicU64=AtomicU64::new(0);
static RETURN_UPDATE:AtomicU64=AtomicU64::new(0);
static DEVICE_FEATURES:AtomicU64=AtomicU64::new(0);
static DEVICE_SEEN:AtomicU64=AtomicU64::new(0);
// 0 = not sampled, 1 = CPU only, 2 = GPU preprocessing, 3 = GPU culling capable.
static GPU_CULL_CAPABILITY:AtomicU64=AtomicU64::new(0);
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
    let admission=bevy::render::pipelined_rendering::platinum_admission_sleep_us();
    let us=micros(at.elapsed()).saturating_sub(admission); HANDOFF.store(us,Relaxed); record(2,us);
    if admission>0 { LIMITER.store(admission,Relaxed); record(3,admission); }
    let parts=bevy::render::pipelined_rendering::mojave_handoff_phases_us();
    for (i,us) in parts.into_iter().enumerate(){HANDOFF_PARTS[i].store(us,Relaxed);record(40+i,us);}
    let (update,ready,wait)=bevy::render::pipelined_rendering::platinum_return_metrics();
    RETURN_READY.store(ready,Relaxed);RETURN_WAIT.store(wait,Relaxed);RETURN_UPDATE.store(update,Relaxed);
    if update>0{record(43,update);}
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
    let returned_render_update=RETURN_UPDATE.swap(0,Relaxed);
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
                    let spike=MainSpike{id:trace.id,interval,main:trace.wall,handoff,handoff_parts,returned_render_update,limiter,phases:trace.phases,systems,state:trace.state,menu:trace.menu,pip_tab:trace.pip_tab};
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
fn render_end(mut trace:ResMut<RenderTrace>, tag:Option<Res<FrameTag>>, device:Option<Res<bevy::render::renderer::RenderDevice>>, queue:Option<Res<bevy::render::renderer::RenderQueue>>, cache:Option<Res<bevy::render::render_resource::PipelineCache>>, preprocessing:Option<Res<bevy::render::batching::gpu_preprocessing::GpuPreprocessingSupport>>) {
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
    if let Some(support)=preprocessing.filter(|p|GPU_CULL_CAPABILITY.load(Relaxed)==0 || p.is_changed()) {
        GPU_CULL_CAPABILITY.store(if support.is_culling_supported(){3}else if support.is_available(){2}else{1},Relaxed);
    }
    // Feature bits belong to the immutable device, not each frame.
    // A changed/replaced resource is sampled again.
    if let Some(device)=device.filter(|d|DEVICE_SEEN.load(Relaxed)==0 || d.is_changed()) {
        let f=device.features();
        let bits=u64::from(f.contains(wgpu::Features::TIMESTAMP_QUERY))
            | (u64::from(f.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS))<<1)
            | (u64::from(f.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES))<<2)
            | (u64::from(f.contains(wgpu::Features::PIPELINE_STATISTICS_QUERY))<<3);
        DEVICE_FEATURES.store(bits,Relaxed);DEVICE_SEEN.store(1,Relaxed);
    }
}
// The old timestamp-only compute bracket returned zero on the iPhone.
// Native command-buffer completion samples supersede it; no extra GPU work.
pub(super) fn install(app:&mut App) {
    app.init_resource::<MainTrace>()
        .add_systems(First,main_begin.before(bevy::time::TimeSystems))
        .add_systems(Last,main_end.after(super::sample_performance).before(crate::frame_pace::cap_rate));
    if let Some(render)=app.get_sub_app_mut(RenderApp) {
        render.init_resource::<RenderTrace>().init_resource::<FrameTag>().add_systems(ExtractSchedule,tag_frame)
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
    let _=writeln!(line,"profile_schema=4 units=us percentile=histogram_upper_bound missed_records={missed} wall_spans_overlap=true");
    let _=writeln!(line,"gpu_timestamp_features device_seen={} query={} encoder={} pass={} pipeline_statistics={}",
        DEVICE_SEEN.load(Relaxed),DEVICE_FEATURES.load(Relaxed)&1!=0,DEVICE_FEATURES.load(Relaxed)&2!=0,DEVICE_FEATURES.load(Relaxed)&4!=0,DEVICE_FEATURES.load(Relaxed)&8!=0);
    let _=writeln!(line,"gpu_queue_probe pending={} issued_main_id={} completed_main_id={} meaning=callback_delay_not_gpu_execution",QUEUE_PENDING.load(Relaxed),QUEUE_ISSUED_FRAME.load(Relaxed),QUEUE_COMPLETED_FRAME.load(Relaxed));
    let _=writeln!(line,"gpu_preprocessing_capability={} meaning=maximum_supported_mode_not_proof_occlusion_executed",match GPU_CULL_CAPABILITY.load(Relaxed){1=>"cpu_only",2=>"preprocessing_only",3=>"culling_supported",_=>"unavailable"});
    let _=writeln!(line,"gpu_bracket disabled=true reason=replaced_by_native_metal");
    let _=writeln!(line,"render_graph_clear_submits_merged cumulative={} meaning=uncovered_window_clear_appended_to_graph",bevy::core_pipeline::schedule::platinum_clear_submits_merged());
    let (shared_camera, shared_totals)=bevy::render::renderer::platinum_shared_camera_totals();
    let _=writeln!(line,"render_shared_camera enabled={} views={} recording_contexts={} encoder_reuses={} scope_seals={} meaning=logical_recording_reuses_not_measured_gpu_time",shared_camera,shared_totals[0],shared_totals[1],shared_totals[2],shared_totals[3]);
    let (batch_finish, finish_totals)=bevy::render::renderer::platinum_batch_finish_totals();
    let _=writeln!(line,"render_encoder_finish batched={} cumulative_slots={} worker_jobs={} submit_groups={} meaning=cpu_finish_jobs_not_gpu_commits",batch_finish,finish_totals[0],finish_totals[1],finish_totals[2]);
    let (commits,attachments)=wgpu::hal::metal::platinum_metal_operations();
    let _=writeln!(line,"native_metal_transitions_avoided cumulative_transit_present={:?} meaning=native_buffers_never_allocated",wgpu::hal::metal::platinum_skipped_transitions());
    let _=writeln!(line,"native_metal_empty_graph_elided cumulative={} meaning=proven_no_native_recording_not_committed",wgpu::hal::metal::platinum_empty_graph_elided());
    let _=writeln!(line,"native_metal_commits cumulative_user={} wait={} empty_signal={} present={} idle={} meaning=actual_commit_calls_in_queue_paths",commits[0],commits[1],commits[2],commits[3],commits[4]);
    let consolidation=wgpu::hal::metal::platinum_submission_consolidation_totals();
    let _=writeln!(line,"native_metal_submission_consolidation cumulative_packed_transfers={} cumulative_appended_transfers={} cumulative_present_transition_submits_elided={} meaning=recording_admissions_and_proven_no_work_present_submits_not_gpu_time",consolidation[0],consolidation[1],consolidation[2]);
    let _=writeln!(line,"native_metal_attachments enabled={} cumulative_render_pass_begins={} load={} clear={} dontcare={} store={} discard={} resolve={} meaning=attachment_actions_not_measured_bandwidth",super::metal_attachment_diagnostics(),attachments[0],attachments[1],attachments[2],attachments[3],attachments[4],attachments[5],attachments[6]);
    // Native encoding totals, not GPU-executed nonempty draws. GPU culling
    // may write zero-instance indirect arguments without removing commands.
    let (icb_enabled, icb)=wgpu::hal::metal::platinum_icb_totals();
    let _=writeln!(line,"native_metal_icb enabled={icb_enabled} cumulative_prepared_batches={} cumulative_prepared_arguments={} cumulative_execute_calls={} cumulative_native_draw_calls_avoided={} cumulative_pool_allocations={} cumulative_unconsumed_batches={} meaning=recorded_native_icb_not_gpu_execution",icb[0],icb[1],icb[2],icb[3],icb[4],icb[5]);
    let draw_counts=wgpu::hal::metal::platinum_native_draw_counts();
    for (role,row) in ["unlabeled","shadow","prepass","main_opaque_3d_includes_fused","transmissive","main_transparent_3d","ui_2d","other"].into_iter().zip(draw_counts) {
        let _=writeln!(line,"native_draw_census role={role} cumulative_passes={} direct_calls={} direct_instances={} indirect_calls={} mesh_task_calls={} meaning=finished_encoding_not_gpu_executed",row[0],row[1],row[2],row[3],row[4]);
    }
    let presented=wgpu::hal::metal::platinum_present_timing();
    let _=writeln!(line,"native_present_intervals completed_pairs={} valid={} invalid={} sum_us={} max_us={} over_25ms={} over_33_34ms={} abandoned={} meaning=adjacent_drawable_presentedTime_samples",
        presented[0],presented[1],presented[2],presented[3],presented[4],presented[5],presented[6],presented[7]);
    let graph_admission=wgpu::hal::metal::platinum_graph_admission_totals();
    let _=writeln!(line,"native_graph_admission pending={} peak_pending={} submitted={} completed={} cumulative_waits={} cumulative_wait_us={} cumulative_deadline_exhausted={} meaning=graph_submission_fence_completion_not_displayed_frames",
        graph_admission[0],graph_admission[1],graph_admission[2],graph_admission[3],graph_admission[4],graph_admission[5],graph_admission[6]);
    let (graph_spans,graph_span_pending)=wgpu::hal::metal::platinum_graph_spans();
    let _=writeln!(line,"native_graph_span samples={} valid={} rejected={} sum_span_us={} max_span_us={} sum_command_execution_us={} valid_cb={} invalid_cb={} pending={graph_span_pending} meaning=sampled_graph_submit_native_gpu_span_not_displayed_frame_time",
        graph_spans[0],graph_spans[1],graph_spans[2],graph_spans[3],graph_spans[4],graph_spans[5],graph_spans[6],graph_spans[7]);
    let coverage=wgpu::hal::metal::platinum_graph_coverage();
    let _=writeln!(line,"native_graph_span_coverage empty_cb_excluded={} all_empty={} oversize={} busy={} partial_samples={} partial_span_sum_us={} partial_execution_sum_us={} meaning=partial_values_never_full_gpu_time",coverage[0],coverage[1],coverage[2],coverage[3],coverage[4],coverage[5],coverage[6]);
    let (submits,roles)=wgpu::hal::metal::platinum_gpu_totals();
    let _=writeln!(line,"native_metal_schema=2 sampling=per_submission_scope role=original_encoder_label");
    for (i,name) in ["untagged","render_graph","late_copy","finalization"].into_iter().enumerate() {
        let row=submits[i];
        let _=writeln!(line,"native_metal_submit scope={name} nonempty_submits={} sampled_submits={} skipped_cb={}",row[0],row[1],row[2]);
        for (kind,r) in ["graph_encoder","copy_encoder","finalize_encoder","other_unknown"].into_iter().zip(roles[i]) {
            if r[0]==0 && r[1]==0 && r[4]==0 {continue;}
            let _=writeln!(line,"native_metal_gpu scope={name} kind={kind} valid_cb={} invalid_cb={} sum_us={} max_us={} pending_cb={} mean_us={:?} meaning=command_buffer_execution_not_frame_gpu_time",
                r[0],r[1],r[2],r[3],r[4],r[2].checked_div(r[0]));
        }
    }
    let (cpu_only,query)=bevy::render::diagnostic::platinum_diagnostic_totals();
    let _=writeln!(line,"legacy_render_diagnostics cpu_only_frames_total={cpu_only} gpu_result_frames_total={query} empty_query_copies_and_maps_avoided=true");
    let (rb,mut sources,overflow)=bevy::render::gpu_readback::platinum_readback_totals();
    let _=writeln!(line,"gpu_readback pool_hits={} pool_misses={} completed_buffers={} buffer_bytes={} completed_textures={} texture_bytes={} completed_total={} mapping_failures={} source_overflow={overflow}",
        rb[0],rb[1],rb[2],rb[3],rb[4],rb[5],rb[6],rb[7]);
    sources.sort_unstable_by_key(|r|std::cmp::Reverse(r.3));
    for (entity,name,texture,count,bytes) in sources.into_iter().take(8) {
        let _=writeln!(line,"gpu_readback_source entity={entity} name={name:?} texture={texture} completed={count} staging_bytes={bytes}");
    }
    let (buffers,mut labels,overflow)=wgpu::hal::metal::platinum_gpu_labels();
    let _=writeln!(line,"native_metal_user_buffers totals_untagged_graph_copy_finalization={buffers:?} untracked_label_samples={overflow}");
    labels.sort_unstable_by_key(|(_,r)|std::cmp::Reverse(r[2]));
    for (label,r) in labels.into_iter().take(12) {
        let _=writeln!(line,"native_metal_graph_label label={label:?} valid_cb={} invalid_cb={} sum_us={} max_us={} pending_cb={} mean_us={:?} meaning=sampled_encoder_not_exclusive_pass",
            r[0],r[1],r[2],r[3],r[4],r[2].checked_div(r[0]));
    }
    let (empty,full)=bevy::render::renderer::platinum_finalization_totals();
    let _=writeln!(line,"frame_finalization dummy_encoders_avoided_total={empty} work_path_total={full} queue_flush_preserved=true");
    let (payload,unknown)=bevy::render::view::platinum_copy_payload_totals();
    let _=writeln!(line,"late_copy_payload bytes_total={payload} unknown_format_copies_total={unknown} meaning=logical_one_direction_not_measured_bandwidth");
    let (late_copies,late_misses)=bevy::render::view::mojave_late_present_totals();
    let _=writeln!(line,"late_present copied_total={late_copies} acquire_or_size_misses_total={late_misses} gpu_bracket_disabled=true");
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
    let _=writeln!(line,"render_return_paths ready_total={} executor_wait_total={} meaning=successful_channel_receives_cumulative",RETURN_READY.load(Relaxed),RETURN_WAIT.load(Relaxed));
    let _=writeln!(line,"main_stall_system_order={:?} + {:?}",&NAMES[ENGINE_BASE..ENGINE_BASE+6],nvf_play::ios_diagnostics::NAMES);
    for x in w.main.iter().copied().flatten(){
        let residual=x.main.map(|m|x.interval.saturating_sub(m.saturating_add(x.handoff).saturating_add(x.limiter)));
        let _=writeln!(line,"main_stall id={} state={:?} menu={} pip_tab={:?} interval_us={} main_us={:?} handoff_us={} handoff_parts_us={:?} returned_render_update_us={} cap_sleep_us={} residual_unattributed_us={:?} update_us={:?} system_us={:?}",x.id,x.state,x.menu,x.pip_tab,x.interval,x.main,x.handoff,x.handoff_parts,x.returned_render_update,x.limiter,residual,x.phases,x.systems);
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
