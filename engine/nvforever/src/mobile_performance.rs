//! Android's explicit performance choices reuse the canonical renderer/settings rows.
//! Manual choices persist; thermal safety affects only the effective workload.
use crate::frame_pace::{self, FramePace};
use crate::graphics::Graphics;
use crate::upscaler::{UpscaleQuality, UpscalerChoice};
use bevy::prelude::*;
use nvf_play::settings::{self, ChoiceList, Setting, Settings, choice_part};

pub(crate) const PRESET_KEY: &str = "mobile-performance";
#[path = "mobile_performance_policy.rs"]
mod policy;
use policy::{Level, Policy, Sample};
#[cfg(target_os="ios")]
use policy::{Sustained,ThermalWorkload};

pub(crate) const RESOLUTION_KEY: &str = "mobile-resolution";
const CUSTOM: &str = "Custom";
/// Desktop smoke runs opt in only to the shared settings routes, not Android runtime.
pub(crate) const TEST_ENV: &str = "NVF_PLAY_TEST_ANDROID_PERFORMANCE";
pub fn enabled() -> bool {
    cfg!(any(target_os = "android", target_os = "ios")) || std::env::var(TEST_ENV).is_ok_and(|v| v == "1")
}

const FSR_UNAVAILABLE: &str =
    "Needs FSR 3.1 support from the current Vulkan renderer; native rendering stays available.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rendering {
    Native,
    Quality,
    Balanced,
    Performance,
    Ultra,
}
impl Rendering {
    #[cfg(not(target_os="ios"))]
    const ALL: [Self; 4] = [Self::Native, Self::Quality, Self::Balanced, Self::Performance];
    #[cfg(target_os="ios")]
    const ALL: [Self; 5] = [Self::Native, Self::Quality, Self::Balanced, Self::Performance, Self::Ultra];
    fn name(self) -> &'static str {
        if cfg!(target_os = "ios") { return match self { Self::Native => "Native (100%)", Self::Quality => "67% (SGSR 2)", Self::Balanced => "60% (SGSR 2)", Self::Performance => "50% (SGSR 2)", Self::Ultra => "33% (SGSR 2)" }; }
        match self {
            Self::Native => "Native (100%)",
            Self::Quality => "67% (FSR)",
            Self::Balanced => "59% (FSR)",
            Self::Performance => "50% (FSR)",
            Self::Ultra => "33% (FSR)",
        }
    }
    fn named(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|r| r.name().eq_ignore_ascii_case(name.trim()))
    }
    fn request(self) -> UpscalerChoice {
        if cfg!(target_os = "ios") { return match self { Self::Native => UpscalerChoice::Off, Self::Quality => UpscalerChoice::Sgsr2(UpscaleQuality::Quality), Self::Balanced => UpscalerChoice::Sgsr2(UpscaleQuality::Balanced), Self::Performance => UpscalerChoice::Sgsr2(UpscaleQuality::Performance), Self::Ultra => UpscalerChoice::Sgsr2(UpscaleQuality::UltraPerformance) }; }
        match self {
            Self::Native => UpscalerChoice::Off,
            Self::Quality => UpscalerChoice::Fsr(UpscaleQuality::Quality),
            Self::Balanced => UpscalerChoice::Fsr(UpscaleQuality::Balanced),
            Self::Performance => UpscalerChoice::Fsr(UpscaleQuality::Performance),
            Self::Ultra => UpscalerChoice::Fsr(UpscaleQuality::UltraPerformance),
        }
    }
    fn from_request(request: UpscalerChoice) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.request() == request)
    }
    fn unavailable(self, world: &World) -> Option<String> {
        if cfg!(target_os = "ios") { return (self != Self::Native && !world.get_resource::<crate::upscaler::sgsr2::Support>().is_some_and(|s| s.0)).then(|| "SGSR 2 unavailable on this renderer; native rendering remains available.".into()); }
        (self != Self::Native
            && !world
                .get_resource::<crate::fsr::FsrSupport>()
                .is_some_and(|s| s.0))
        .then(|| FSR_UNAVAILABLE.to_string())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Preset {
    Battery,
    Balanced,
    Quality,
}
impl Preset {
    const ALL: [Self; 3] = [Self::Battery, Self::Balanced, Self::Quality];
    fn name(self) -> &'static str {
        match self {
            Self::Battery => "Battery",
            Self::Balanced => "Balanced",
            Self::Quality => "Quality",
        }
    }
    fn named(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|p| p.name().eq_ignore_ascii_case(name.trim()))
    }
    fn cap(self) -> u32 {
        if self == Self::Battery { 30 } else { 60 }
    }
    fn rendering(self) -> Rendering {
        match self {
            Self::Battery => Rendering::Performance,
            Self::Balanced => if cfg!(target_os = "ios") { Rendering::Balanced } else { Rendering::Quality },
            Self::Quality => Rendering::Native,
        }
    }
}

fn rendering_chosen(world: &World) -> String {
    Rendering::from_request(world.resource::<Graphics>().upscaler)
        .map_or(CUSTOM, Rendering::name)
        .to_string()
}
fn matched_preset(cap: u32, requested: UpscalerChoice) -> &'static str {
    Preset::ALL
        .into_iter()
        .find(|p| p.cap() == cap && p.rendering().request() == requested)
        .map_or(CUSTOM, Preset::name)
}
fn preset_chosen(world: &World) -> String {
    let (Some(pace), Some(graphics)) = (
        world.get_resource::<FramePace>(),
        world.get_resource::<Graphics>(),
    ) else {
        return CUSTOM.into();
    };
    matched_preset(pace.cap, graphics.upscaler).to_string()
}
fn log_reading(
    pace: Res<FramePace>,
    graphics: Res<Graphics>,
    mut before: Local<Option<(u32, UpscalerChoice)>>,
) {
    let now = (pace.cap, graphics.upscaler);
    if *before == Some(now) {
        return;
    }
    *before = Some(now);
    info!(
        "mobile performance: {}; frame cap {}; requested world {}",
        matched_preset(now.0, now.1),
        now.0,
        Rendering::from_request(now.1).map_or(CUSTOM, Rendering::name)
    );
}

fn names(mut names: Vec<String>, current: String) -> Vec<String> {
    if current == CUSTOM {
        names.push(current);
    }
    names
}
fn row(world: &World, key: &str) -> Option<usize> {
    world.get_resource::<Settings>()?.index(key)
}

/// The real row routes mark user ownership, persist canonical settings and latch any
/// renderer pipeline change. No mobile shadow copy can override those rows on reload.
fn pick_rendering(world: &mut World, name: &str) -> bool {
    let Some(rendering) = Rendering::named(name) else {
        return false;
    };
    if rendering.unavailable(world).is_some() {
        return false;
    }
    let (Some(upscaler), Some(quality)) = (
        row(world, crate::settings::UPSCALER_KEY),
        row(world, crate::settings::QUALITY_KEY),
    ) else {
        return false;
    };
    let settings = world.resource::<Settings>();
    if settings.disabled_status(world, upscaler).is_some() {
        return false;
    }
    let backend = if rendering == Rendering::Native {
        "Off"
    } else if cfg!(target_os = "ios") { "SGSR 2" } else {
        "FSR 3.1"
    };
    if settings
        .choice_unavailable(world, upscaler, backend)
        .is_some()
    {
        return false;
    }
    settings::pick(world, upscaler, backend);
    if let UpscalerChoice::Fsr(q) | UpscalerChoice::Sgsr2(q) = rendering.request() {
        settings::pick(world, quality, q.name());
    }
    world.resource::<Graphics>().upscaler == rendering.request()
}
/// A synchronous request to the canonical row, not another persisted cap.
struct FrameLimit {
    row: usize,
    name: Option<String>,
    part: f32,
}
impl FrameLimit {
    fn for_cap(world: &World, cap: u32) -> Option<Self> {
        let index = frame_pace::CAPS.iter().position(|&value| value == cap)?;
        let settings = world.get_resource::<Settings>()?;
        let row = settings.index("frame-cap")?;
        if settings.disabled_status(world, row).is_some() { return None; }
        let name = if let Some(choices) = settings.choices(row) {
            let name = if cap == 0 { "Off".to_string() } else { cap.to_string() };
            if !(choices.names)(world).contains(&name)
                || settings.choice_unavailable(world, row, &name).is_some() { return None; }
            Some(name)
        } else {
            settings.list()[row].slider?;
            None
        };
        Some(Self { row, name, part: choice_part(index, frame_pace::CAPS.len()) })
    }
    fn take(self, world: &mut World) -> bool {
        if let Some(name) = self.name {
            // pick reports an unchanged choice as false; the old slider request
            // succeeded without writing in that case, and the aliases still do.
            if world.resource::<Settings>().choices(self.row)
                .is_some_and(|c| (c.chosen)(world) == name) { return true; }
            settings::pick(world, self.row, &name)
        } else {
            settings::set_slider(world, self.row, self.part).is_some()
        }
    }
}

fn pick_preset(world: &mut World, name: &str) -> bool {
    let Some(preset) = Preset::named(name) else {
        return false;
    };
    let Some(cap) = FrameLimit::for_cap(world, preset.cap()) else {
        return false;
    };
    // Refuse unsupported rendering before changing either part of the preset.
    if !pick_rendering(world, preset.rendering().name()) {
        return false;
    }
    cap.take(world)
}
fn rendering_unavailable(world: &World, name: &str) -> Option<String> {
    Rendering::named(name)?.unavailable(world)
}
fn preset_unavailable(world: &World, name: &str) -> Option<String> {
    Preset::named(name)?.rendering().unavailable(world)
}
fn rendering_label(world: &World, name: &str) -> String {
    if rendering_unavailable(world, name).is_some() && rendering_chosen(world) == name {
        format!("{name} (native fallback)")
    } else {
        name.to_string()
    }
}
fn preset_label(world: &World, name: &str) -> String {
    if preset_unavailable(world, name).is_some() && preset_chosen(world) == name {
        format!("{name} (native fallback)")
    } else {
        name.to_string()
    }
}

// A separate output drawable scale; world resolution is relative to this
// target. Changes are applied only at launch, avoiding resize races mid-game.
#[cfg(target_os="ios")]
#[derive(Resource, Clone, Copy, Default)]
pub(crate) enum OutputResolution {
    Native,
    Balanced,
    #[default]
    Low,
}
#[cfg(target_os="ios")]
impl OutputResolution {
    pub(crate) fn from_name(value: &str) -> Option<Self> {
        match value.trim() { "Native" => Some(Self::Native), "Balanced" => Some(Self::Balanced), "Low" => Some(Self::Low), _ => None }
    }
    pub(crate) fn name(self) -> &'static str {
        match self { Self::Native=>"Native", Self::Balanced=>"Balanced", Self::Low=>"Low" }
    }
    pub(crate) fn content_scale(self) -> Option<&'static str> {
        match self { Self::Native=>None, Self::Balanced=>Some("2.0"), Self::Low=>Some("1.5") }
    }
}
// Upgrade older saved settings once: preserve other graphics/gameplay rows.
// This migration is virtual until settings are saved, and never changes a
// profile that already contains the new output-resolution row.
#[cfg(target_os="ios")]
fn sustained_defaults(text:&str)->String {
    let section=settings::SECTION;
    if crate::ios_platform::benchmark_active() { return text.to_string(); }
    let get=|key|fnv_install::ini_get(text,section,key);
    let mut migrated=text.to_string();
    if get("mobile-output-resolution").is_none() {
        for (key,value) in [("mobile-output-resolution","Low"),("frame-cap","60"),
            ("mobile-spatial-scaling","0"),("mobile-thermal-auto","1"),("mobile-resolution-auto","0")] {
            if get(key).is_none() { migrated=fnv_install::ini_set(&migrated,section,key,value); }
        }
        if get("upscaler").is_none() && get("fsr-upscaling").is_none() {
            migrated=fnv_install::ini_set(&migrated,section,"upscaler","SGSR 2");
            if get("upscaler-quality").is_none() {
                migrated=fnv_install::ini_set(&migrated,section,"upscaler-quality","Balanced");
            }
        }
    }
    // Build 178's Low request still used the native 3x drawable on the
    // tested phone. Preserve its 956x440 world on the repaired 1.5x output
    // by migrating only the exact old Low/Ultra pairing once.
    if get("mobile-resolution-calibrated-v1").is_none()
        && get("mobile-output-resolution").as_deref()==Some("Low")
        && get("upscaler").as_deref()==Some("SGSR 2")
        && get("upscaler-quality").as_deref()==Some("Ultra Performance") {
        migrated=fnv_install::ini_set(&migrated,section,"upscaler-quality","Quality");
    }
    migrated
}

pub fn register(app: &mut App) {
    #[cfg(target_os="ios")]
    {
        app.init_resource::<OutputResolution>();
        settings::add_ini_migration(app,"mobile-output-resolution",sustained_defaults);
        if !crate::ios_platform::benchmark_active() {
            settings::add_ini_factory_defaults(app, include_str!("ios_factory_graphics.ini"));
        }
        // Persist the calibration on the next normal settings save, without
        // exposing an internal migration marker or writing files on read.
        settings::add_setting(app,Setting {
            key:"mobile-resolution-calibrated-v1",group:"Display",label:"Resolution calibration",
            note:"Internal settings migration marker.",switches:"",
            get: |_|true,set:|_,_|{},slider:None,
        });
        settings::set_shown_when(app,"mobile-resolution-calibrated-v1","mobile-resolution-calibrated-v1",|_|false);
    }
    app.init_resource::<ThermalSettings>()
        .init_resource::<ThermalRuntime>()
        .init_resource::<Time<Real>>()
        .add_message::<bevy::window::AppLifecycle>()
        .add_message::<bevy::window::WindowFocused>()
        .add_systems(
            Update,
            (
                thermal_update.before(crate::upscaler::follow_request),
                log_reading,
            ),
        );
    let setting = |key, label, note| Setting {
        key,
        group: "Display",
        label,
        note,
        switches: "",
        get: |_| false,
        set: |_, _| {},
        slider: None,
    };
    #[cfg(target_os="ios")]
    settings::add_choice_list(
        app,
        setting("mobile-output-resolution","Output resolution","Balanced uses a 2x iOS backing scale, Low uses 1.5x, Native uses the device scale. Reduces the actual drawable, post-processing and UI pixel count. Restart to apply. World resolution is relative to this output."),
        ChoiceList {
            names: |_| vec!["Native".into(),"Balanced".into(),"Low".into()],
            chosen: |w| w.resource::<OutputResolution>().name().into(),
            pick: |w,name| {
                let Some(value)=OutputResolution::from_name(name) else {return false;};
                *w.resource_mut::<OutputResolution>()=value;
                crate::ios_platform::notice("Output resolution saved. Restart Platinum Engine to apply it.".into());
                true
            },
            save: |w| w.resource::<OutputResolution>().name().into(),
            load: |w,name| {
                let Some(value)=OutputResolution::from_name(name) else {return false;};
                *w.resource_mut::<OutputResolution>()=value;
                true
            },
            ask_keep:false,
        },
    );
    #[cfg(target_os="ios")]
    settings::add_choice_list(
        app,
        setting("mobile-texture-detail", "Texture detail", "Full uses original textures. Half and Quarter drop the highest available world DDS mip levels, reducing real texture memory. Restart for all already-loaded textures to change. UI and textures without suitable mips remain intact."),
        ChoiceList {
            names: |_| vec!["Full".into(), "Half".into(), "Quarter".into()],
            chosen: |_| ["Full","Half","Quarter"][nvf_assets::texture::mobile_texture_detail() as usize].into(),
            pick: |_, name| {
                if !set_texture_detail(name) { return false; }
                crate::ios_platform::notice("Texture detail saved. Restart Platinum Engine to apply it to all loaded world textures.".into());
                true
            },
            save: |_| ["Full","Half","Quarter"][nvf_assets::texture::mobile_texture_detail() as usize].into(),
            load: |_, name| set_texture_detail(name),
            ask_keep: false,
        },
    );
    #[cfg(target_os="ios")]
    {
        app.init_resource::<crate::upscaler::sgsr2::SpatialScaling>();
        settings::add_setting(app,Setting {
            key:"mobile-spatial-scaling",group:"Display",label:"Fast spatial anti-aliasing",
            note:"On: low-overhead edge and subpixel reconstruction. Off: temporal SGSR 2, which can reduce motion shimmer further but uses motion vectors and history. World and output resolution are unchanged.",
            switches:"",get:|w|w.resource::<crate::upscaler::sgsr2::SpatialScaling>().0,
            set:|w,on|w.resource_mut::<crate::upscaler::sgsr2::SpatialScaling>().0=on,slider:None,
        });
    }
    #[cfg(target_os="ios")]
    settings::add_setting(app, Setting {
        key: "mobile-resolution-auto", group: "Display", label: "Automatic resolution scaling",
        note: "Reduce world resolution when frame budgets are missed or thermal pressure rises. Restore gradually when cool. Off keeps the selected resolution fixed.",
        switches: "", get: |w| w.resource::<ThermalSettings>().resolution_auto,
        set: |w,on| w.resource_mut::<ThermalSettings>().resolution_auto=on, slider: None,
    });
    settings::add_choice_list(
        app,
        setting(
            PRESET_KEY,
            "Mobile preset",
            if cfg!(target_os = "ios") { "Battery: 30 FPS/50%; Balanced: 60 FPS/60%; Quality: 60 FPS/native. Output resolution is separate." } else { "Battery: 30 FPS/50% world; Balanced: 60 FPS/67%; Quality: 60 FPS/native. Reduced resolutions need a supported upscaler; menus stay sharp and other graphics choices stay unchanged." },
        ),
        ChoiceList {
            names: |w| {
                names(
                    Preset::ALL.iter().map(|p| p.name().to_string()).collect(),
                    preset_chosen(w),
                )
            },
            chosen: preset_chosen,
            pick: pick_preset,
            save: preset_chosen,
            // Persisted canonical rows are the truth, regardless of alias read order.
            load: |_, name| name.eq_ignore_ascii_case(CUSTOM) || Preset::named(name).is_some(),
            ask_keep: false,
        },
    );
    settings::set_choice_unavailable(app, PRESET_KEY, preset_unavailable);
    settings::set_choice_labels(app, PRESET_KEY, preset_label);
    settings::add_choice_list(
        app,
        setting(
            RESOLUTION_KEY,
            "World resolution",
            "World width and height as a percentage of the current output target. Smaller choices use the platform upscaler and need renderer support. Native uses the full output target. Menus use the output target.",
        ),
        ChoiceList {
            names: |w| {
                names(
                    Rendering::ALL
                        .iter()
                        .map(|r| r.name().to_string())
                        .collect(),
                    rendering_chosen(w),
                )
            },
            chosen: rendering_chosen,
            pick: pick_rendering,
            save: rendering_chosen,
            load: |_, name| name.eq_ignore_ascii_case(CUSTOM) || Rendering::named(name).is_some(),
            ask_keep: false,
        },
    );
    settings::set_choice_unavailable(app, RESOLUTION_KEY, rendering_unavailable);
    settings::set_choice_labels(app, RESOLUTION_KEY, rendering_label);
    settings::add_choice_list(
        app,
        setting(
            "mobile-fps",
            "Frame rate limit",
            "60 FPS targets smooth gameplay; 30 FPS reduces power use. Actual FPS depends on workload and display cadence.",
        ),
        ChoiceList {
            names: |w| names(vec!["30".into(), "60".into()], fps_chosen(w)),
            chosen: fps_chosen,
            pick: pick_fps,
            save: fps_chosen,
            load: |_, value| matches!(value, "30" | "60" | CUSTOM) || cfg!(target_os="ios") && matches!(value,"90"|"120"|"144"|"Off"),
            ask_keep: false,
        },
    );
    settings::add_setting(
        app,
        Setting {
            key: "mobile-thermal-auto",
            group: "Display",
            label: "Automatic thermal adjustment",
            note: if cfg!(target_os="ios") { "Save power in menus. Serious and critical thermal protection is always on." } else { "Reduce workload in menus and while hot, then recover when cool. Saved choices stay." },
            switches: "",
            get: |w| w.resource::<ThermalSettings>().automatic,
            set: |w, automatic| w.resource_mut::<ThermalSettings>().automatic = automatic,
            slider: None,
        },
    );
    settings::add_choice_list(
        app,
        setting(
            "mobile-thermal-status",
            "Thermal adjustment status",
            if cfg!(target_os="ios") { "Shows the sustainable FPS limit and optional automatic resolution. Serious heat reduces the limit further." } else { "Shows the temporary limit. Native rendering stays native; automatic resolution changes apply to supported upscalers. Phone thermal reports may be incomplete." },
        ),
        ChoiceList {
            names: |w| vec![thermal_status(w)],
            chosen: thermal_status,
            pick: |_, _| false,
            save: |_| "Status".into(),
            load: |_, _| true,
            ask_keep: false,
        },
    );
}

#[derive(Resource)]
struct ThermalSettings { automatic: bool, resolution_auto: bool }
impl Default for ThermalSettings { fn default() -> Self { Self { automatic: cfg!(target_os = "ios"), resolution_auto: false } } }
#[cfg(target_os="ios")]
fn set_texture_detail(name:&str)->bool {
    let skip=match name {"Full"=>0,"Half"=>1,"Quarter"=>2,_=>return false};
    nvf_assets::texture::set_mobile_texture_detail(skip);
    true
}

#[derive(Resource)]
pub(crate) struct ThermalRuntime {
    policy: Policy,
    sample: Option<Sample>,
    #[cfg(any(target_os = "android", target_os = "ios"))]
    last_poll: Option<std::time::Duration>,
    suspended: bool,
    running: bool,
    focused: bool,
    #[cfg(target_os = "ios")]
    ios_menu_saving: bool,
    #[cfg(target_os="ios")]
    ios_quiet_transitions: u64,
    #[cfg(target_os="ios")]
    resolution_auto: bool,
    #[cfg(target_os="ios")]
    resolution_policy: Policy,
    #[cfg(target_os="ios")]
    sustained: Sustained,
    #[cfg(target_os="ios")]
    workload: ThermalWorkload,
    #[cfg(target_os="ios")]
    thermal_notification_seen: u64,
    #[cfg(target_os="ios")]
    automatic_cap: bool,
    #[cfg(target_os = "ios")]
    ios_critical: bool,
    #[cfg(target_os = "ios")]
    ios_thermal_ms: [u64;4],
    #[cfg(target_os = "ios")]
    ios_thermal_transitions: u64,
}
impl Default for ThermalRuntime {
    fn default() -> Self {
        Self {
            policy: Policy::default(),
            sample: None,
            #[cfg(any(target_os = "android", target_os = "ios"))]
            last_poll: None,
            suspended: false,
            running: true,
            focused: true,
            #[cfg(target_os = "ios")]
            ios_menu_saving: false,
            #[cfg(target_os="ios")]
            ios_quiet_transitions: 0,
            #[cfg(target_os="ios")]
            resolution_auto: false,
            #[cfg(target_os="ios")]
            resolution_policy: Policy::default(),
            #[cfg(target_os="ios")]
            sustained: Sustained::default(),
            #[cfg(target_os="ios")]
            workload: ThermalWorkload::default(),
            #[cfg(target_os="ios")]
            thermal_notification_seen: 0,
            #[cfg(target_os="ios")]
            automatic_cap: false,
            #[cfg(target_os = "ios")]
            ios_critical: false,
            #[cfg(target_os = "ios")]
            ios_thermal_ms: [0;4],
            #[cfg(target_os = "ios")]
            ios_thermal_transitions: 0,
        }
    }
}
#[cfg(target_os = "ios")]
pub(crate) fn quiet_menu_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("NVF_PLATINUM_QUIET_MENU")
        .as_deref() != Some(std::ffi::OsStr::new("0")))
}

impl ThermalRuntime {
    #[cfg(target_os="ios")]
    pub(crate) fn workload_rank(&self)->u8 {
        // Keep A/B comparisons stable unless explicitly opted into adaptive
        // discretionary work. OS safety ceilings remain unconditional.
        if crate::ios_platform::benchmark_active()
            && !crate::ios_platform::benchmark_sustained_workload()
            && !crate::ios_platform::thermal_speculation_enabled() { 0 }
        else { self.workload.rank }
    }
    #[cfg(target_os = "ios")]
    pub(crate) fn quiet_menu_allowed(&self) -> bool {
        !self.suspended && !crate::ios_platform::benchmark_active()
    }
    #[cfg(target_os = "ios")]
    pub(crate) fn set_quiet_menu(&mut self, idle: bool) {
        if idle != self.ios_menu_saving {
            self.ios_menu_saving = idle;
            self.ios_quiet_transitions = self.ios_quiet_transitions.saturating_add(1);
        }
    }
    pub(crate) fn effective_cap(&self,requested:u32)->u32 {
        #[cfg(target_os="ios")]
        let requested=crate::ios_platform::benchmark_cap(requested);
        #[cfg(not(target_os="ios"))]
        let cap=self.policy.cap(requested);
        #[cfg(target_os="ios")]
        // One iOS workload ceiling owns hysteresis. The legacy Policy
        // remains for status/Android but must not apply a second cap.
        let cap=self.workload.cap(requested);
        #[cfg(target_os="ios")]
        {
            let ceiling=if self.ios_critical {20} else if self.ios_menu_saving {30} else {0};
            if ceiling!=0 {return if cap==0 {ceiling} else {cap.min(ceiling)};}
        }
        cap
    }
    #[cfg(target_os="ios")]
    pub(crate) fn thermal_diagnostics(&self)->String {
        let (trial,backoff)=self.workload.recovery_state();
        format!("thermal_recovery trial_active={trial} retry_backoff={backoff} cumulative_rollbacks={} cumulative_confirmed={} cumulative_interrupted={}\nthermal_workload independent_rank={} fair_ms={} serious_ms={} notifications={} pressure_active={} high_windows={} low_windows={} sampled_cpu_cores={:?} sampled_graph_ms={:?}\nsustained_workload rank={} measured_update_fps={:?} fair_ms={} automatic_cap={}\nthermal_policy level={:?} menu_power_saving={} critical_cap={} adaptive_rank={} resolution_policy={} observed_state_ms_nominal_fair_serious_critical={:?} observed_transitions={} quiet_menu_enabled={} quiet_menu_transitions={}\nthermal_control_independent protection_ceiling={} protection_transitions={} measured_pressure_escalations={} thermal_floor_escalations={} quiet_workload_recoveries={} applied_discretionary_rank={} meaning=zero_ceiling_no_os_protection",
            self.workload.recovery_rollbacks,self.workload.recovery_confirmed,self.workload.recovery_interrupted,
            self.workload.rank,self.workload.fair_ms,self.workload.serious_ms,self.thermal_notification_seen,self.workload.pressure_active,self.workload.high_windows,self.workload.low_windows,self.workload.cpu_cores,self.workload.graph_ms,self.sustained.rank,self.sustained.fps,self.sustained.fair_ms,self.automatic_cap,self.policy.level,self.ios_menu_saving,self.ios_critical,if self.resolution_auto { self.resolution_policy.fsr_rank(0).max(self.sustained.rank) } else {0},if self.resolution_auto{"automatic"}else{"manual"},self.ios_thermal_ms,self.ios_thermal_transitions,quiet_menu_enabled(),self.ios_quiet_transitions,self.workload.protection_ceiling,self.workload.protection_transitions,self.workload.pressure_escalations,self.workload.thermal_floor_escalations,self.workload.quiet_recoveries,self.workload_rank())
    }
    pub(crate) fn render_request(
        &self,
        requested: UpscalerChoice,
        supported: bool,
    ) -> UpscalerChoice {
        // Independent opt-in: fixed mode preserves the selected resolution.
        #[cfg(target_os="ios")]
        let requested = {
            if !self.resolution_auto || !supported { return requested; }
            match requested {
                UpscalerChoice::Off if self.resolution_policy.level != Level::Manual || self.sustained.rank>0 =>
                    UpscalerChoice::Sgsr2(UpscaleQuality::NativeAa),
                other => other,
            }
        };
        let quality = match requested { UpscalerChoice::Fsr(q) | UpscalerChoice::Sgsr2(q) => q, _ => return requested };
        if !supported {
            return requested;
        }
        let rank = match quality {
            UpscaleQuality::NativeAa => 0,
            UpscaleQuality::Quality => 1,
            UpscaleQuality::Balanced => 2,
            UpscaleQuality::Performance => 3,
            UpscaleQuality::UltraPerformance => 4,
        };
        #[cfg(target_os="ios")]
        let effective_rank = self.resolution_policy.fsr_rank(rank).max(self.sustained.rank);
        #[cfg(not(target_os="ios"))]
        let effective_rank = self.policy.fsr_rank(rank);
        let quality = match effective_rank {
            0 => UpscaleQuality::NativeAa,
            1 => UpscaleQuality::Quality,
            2 => UpscaleQuality::Balanced,
            3 => UpscaleQuality::Performance,
            _ => UpscaleQuality::UltraPerformance,
        };
        if matches!(requested, UpscalerChoice::Sgsr2(_)) { UpscalerChoice::Sgsr2(quality) } else { UpscalerChoice::Fsr(quality) }
    }
}

/// Absolute iOS frame ceiling, shared by saved settings, launch and benchmark overrides.
#[cfg(target_os="ios")]
pub(crate) fn ios_frame_cap(requested: u32) -> u32 { policy::sustained_gameplay_cap(requested) }

/// The actual limiter uses this without changing the requested/persisted FramePace.
/// Absent on desktop: the original cap is returned exactly.
pub(crate) fn runtime_cap(world: &World, requested: u32) -> u32 {
    if let Some(runtime)=world.get_resource::<ThermalRuntime>() {return runtime.effective_cap(requested);}
    #[cfg(target_os="ios")]
    let requested=crate::ios_platform::benchmark_cap(requested);
    requested
}

// Lightweight rolling window using existing Metal completion counters.
// No additional native command buffers, callbacks, timers or worker threads.
#[cfg(target_os="ios")]
#[derive(Default)]
struct ThermalProbe {
    previous: Option<(u64,Option<f64>,[u64;8])>,
    context: Option<(u32,i32)>,
}
#[cfg(target_os="ios")]
impl ThermalProbe {
    fn reset(&mut self) {self.previous=None;self.context=None;}
    fn sample(&mut self, now:u64, cap:u32, status:i32)->Option<(Option<f64>,Option<f64>)> {
        // A changed cap or OS state starts a new measurement window.
        // Do not compare mixed-cadence or mixed-thermal-state observations.
        if self.context!=Some((cap,status)) {
            self.previous=None;
            self.context=Some((cap,status));
        }
        if self.previous.as_ref().is_some_and(|(t,_,_)|now.saturating_sub(*t)<5000) {return None;}
        let cpu=crate::ios_platform::process_cpu_seconds();
        let (gpu,_pending)=wgpu::hal::metal::platinum_graph_spans();
        let (last,old_cpu,old_gpu)=self.previous.replace((now,cpu,gpu))?;
        let elapsed=now.saturating_sub(last);
        if !(5000..=7500).contains(&elapsed) {return Some((None,None));}
        let cores=cpu.zip(old_cpu).and_then(|(new,old)|{
            let v=(new-old)*1000.0/elapsed as f64;
            (v.is_finite() && v>=0.0 && v<=32.0).then_some(v)
        });
        // Valid complete spans only. The rejected samples are never mixed
        // into the duration, and sparse/low-quality windows are ignored.
        let valid=gpu[1].saturating_sub(old_gpu[1]);
        let rejected=gpu[2].saturating_sub(old_gpu[2]);
        let span=gpu[3].checked_sub(old_gpu[3]);
        let graph=span.filter(|_|valid>=3 && valid>=rejected)
            .map(|us|us as f64/valid as f64/1000.0)
            .filter(|ms|ms.is_finite() && *ms>0.0 && *ms<=250.0);
        Some((cores,graph))
    }
}

fn thermal_update(
    time: Res<Time<Real>>,
    settings: Res<ThermalSettings>,
    mut runtime: ResMut<ThermalRuntime>,
    mut lifecycle: MessageReader<bevy::window::AppLifecycle>,
    mut focus: MessageReader<bevy::window::WindowFocused>,
    play: Option<Res<State<nvf_play::PlayState>>>,
    #[cfg(target_os="ios")] graphics: Option<Res<Graphics>>,
    #[cfg(target_os="ios")] pace: Option<Res<FramePace>>,
    #[cfg(target_os="ios")] support: Option<Res<crate::upscaler::sgsr2::Support>>,
    #[cfg(target_os="ios")] loading: Option<Res<nvf_play::loading::Loading>>,
    #[cfg(target_os="ios")] pipboy: Option<Res<nvf_play::pipboy::PipBoy>>,
    #[cfg(target_os="ios")] mut thermal_probe: Local<ThermalProbe>,
) {
    let mut boundary = false;
    for event in lifecycle.read() {
        boundary = true;
        match event {
            bevy::window::AppLifecycle::Suspended => runtime.running = false,
            bevy::window::AppLifecycle::Running => runtime.running = true,
            _ => {}
        }
    }
    for event in focus.read() {
        boundary = true;
        runtime.focused = event.focused;
    }
    runtime.suspended = !runtime.running || !runtime.focused;
    if boundary {
        runtime.policy = Policy::default();
        #[cfg(target_os="ios")]
        { runtime.resolution_policy = Policy::default(); runtime.sustained=Sustained::default(); runtime.workload.interrupt(); }
        runtime.sample = None;
        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            runtime.last_poll = None;
        }
    }
    let elapsed = time.elapsed();
    #[cfg(target_os = "android")]
    if !runtime.suspended
        && runtime
            .last_poll
            .is_none_or(|last| elapsed.saturating_sub(last).as_secs() >= 1)
    {
        runtime.sample = crate::android::activity_string("performanceState", None)
            .ok()
            .and_then(|s| Sample::parse(&s));
        runtime.last_poll = Some(elapsed);
    }
    #[cfg(target_os = "ios")]
    let thermal_notifications=crate::ios_platform::thermal_notification_generation();
    #[cfg(target_os = "ios")]
    if !runtime.suspended && (thermal_notifications!=runtime.thermal_notification_seen || runtime.last_poll.is_none_or(|last| elapsed.saturating_sub(last).as_secs() >= 2)) {
        // Read the actual state after a native notification. A bounded poll
        // remains the fallback if registration or notification delivery fails.
        runtime.thermal_notification_seen=thermal_notifications;
        // Account only for bounded foreground polling intervals. Do not infer
        // thermal residency across suspension or long stalls.
        let next=crate::ios_platform::thermal_state().map(|state| Sample { active: true, status: policy::ios_status(state), headroom_milli: -1, age_ms: 0 });
        if let (Some(before),Some(last))=(runtime.sample,runtime.last_poll) {
            let duration=elapsed.saturating_sub(last);
            if duration.as_millis()<=5000 {
                let index=match before.status {0=>0,1=>1,3=>2,_=>3};
                runtime.ios_thermal_ms[index]=runtime.ios_thermal_ms[index].saturating_add(duration.as_millis() as u64);
            }
            if next.is_some_and(|after|after.status!=before.status) {
                runtime.ios_thermal_transitions=runtime.ios_thermal_transitions.saturating_add(1);
            }
        }
        runtime.sample=next;
        runtime.last_poll = Some(elapsed);
    }
    #[cfg(target_os = "ios")]
    {
        // Reduce drawing while menus are open; do not change gameplay/physics
        // or the persisted requested cap. Exclude ordinary A/B benchmarks.
        runtime.resolution_auto=settings.resolution_auto && !crate::ios_platform::benchmark_active();
        runtime.automatic_cap=!crate::ios_platform::benchmark_active();
        if !quiet_menu_enabled() {
            runtime.ios_menu_saving=settings.automatic && !runtime.suspended
                && !crate::ios_platform::benchmark_active()
                && play.as_deref().is_some_and(|s| *s.get()==nvf_play::PlayState::Menu)
                && !pipboy.as_ref().is_some_and(|p|p.opening());
        } else if boundary || !runtime.quiet_menu_allowed()
            || !play.as_deref().is_some_and(|s| *s.get()==nvf_play::PlayState::Menu)
        {
            // Restore normal pacing before any gameplay system sees the cap.
            runtime.set_quiet_menu(false);
        }
        // The actual opaque-menu admission decision is made in Last, after
        // input and camera hold/restore have been resolved.
        // Critical OS feedback always enforces the emergency ceiling, even in
        // manual or benchmark mode. Serious uses hysteresis in ordinary gameplay.
        // Missing feedback, backgrounding and focus loss cannot release an
        // already-active emergency ceiling. Only a fresh reading can.
        if !runtime.suspended {
            if let Some(sample)=runtime.sample.filter(|s|s.usable()) {
                runtime.ios_critical=sample.status>=6;
            }
        }
    }
    let sample = if runtime.suspended {
        None
    } else {
        runtime.sample
    };
    #[cfg(target_os="ios")]
    {
        let consent = runtime.resolution_auto;
        let previous_workload=runtime.workload.rank;
        let previous_ceiling=runtime.workload.protection_ceiling;
        // Safety is independent of saved preferences and benchmark mode.
        // Benchmark comparisons must opt into telemetry-driven adaptation.
        // Persisted automatic settings cannot silently enable it for an A/B.
        // OS thermal ceilings below remain independent of this selection.
        let enabled=true;
        let discretionary=!crate::ios_platform::benchmark_active()
            || crate::ios_platform::benchmark_sustained_workload()
            || crate::ios_platform::thermal_speculation_enabled();
        let now=elapsed.as_millis().try_into().unwrap_or(u64::MAX);
        let gameplay=play.as_ref().is_some_and(|s|*s.get()==nvf_play::PlayState::Playing)
            && !loading.as_ref().is_some_and(|loading|loading.active())
            && !pipboy.as_ref().is_some_and(|p|p.opening());
        let status=sample.filter(|s|s.usable()).map(|s|s.status);
        runtime.workload.update(now,enabled,status);
        if discretionary && !boundary && !runtime.suspended && gameplay && status.is_some() {
            let cap=runtime.effective_cap(pace.as_ref().map_or(60,|p|p.cap));
            let status=status.unwrap();
            if thermal_probe.context!=Some((cap,status)) {runtime.workload.restart_pressure_window();}
            if let Some((cpu,gpu))=thermal_probe.sample(now,cap,status) {
                runtime.workload.observe_pressure(cpu,gpu,cap,status);
                runtime.workload.recover_discretionary(now,status);
            }
        } else {
            thermal_probe.reset();
            if discretionary {
                // Menu/loading gaps, missing readings and suspended probes are
                // not cooling evidence. Invalidate sample comparisons and
                // freeze discretionary recovery, retaining confirmed pressure.
                // Explicit lifecycle interruption already resets the latch.
                runtime.workload.restart_pressure_window();
            } else {
                runtime.workload.clear_pressure();
            }
        }
        // OS safety is independent of benchmark consent. Queue pacing
        // remains bounded and cannot change simulation or selected resolution.
        let pace_graph = !boundary && !runtime.suspended && gameplay
            && status.is_some_and(|status| (discretionary || status >= 3)
                && runtime.workload.pace_graph(runtime.effective_cap(pace.as_ref().map_or(60,|p|p.cap)),status));
        wgpu::hal::metal::platinum_set_thermal_graph_pacing(pace_graph);
        if previous_workload!=runtime.workload.rank || previous_ceiling!=runtime.workload.protection_ceiling {
            info!("native thermal workload: rank {} -> {}, protection ceiling {} -> {}, resolution_auto={consent}",previous_workload,runtime.workload.rank,previous_ceiling,runtime.workload.protection_ceiling);
        }
        runtime.resolution_policy.update(
            elapsed.as_millis().try_into().unwrap_or(u64::MAX),
            consent,
            sample.map(policy::ios_resolution_sample),
        );
        let baseline=graphics.as_ref().map_or(0,|g| match g.upscaler.sgsr2() {
            Some(UpscaleQuality::Quality)=>1,
            Some(UpscaleQuality::Balanced)=>2,
            Some(UpscaleQuality::Performance)=>3,
            Some(UpscaleQuality::UltraPerformance)=>4,
            _=>0,
        });
        let enabled=consent && support.as_ref().is_some_and(|s|s.0);
        // Intentional thermal throttling is not a missed resolution budget.
        let cap=runtime.effective_cap(pace.as_ref().map_or(60,|p|p.cap));
        runtime.sustained.update(elapsed.as_millis().try_into().unwrap_or(u64::MAX),
            time.delta_secs_f64()*1000.0,enabled,gameplay,sample.map(|s|s.status),baseline,cap);
    }
    let previous = runtime.policy.level;
    // A persisted manual preference must not defeat Serious thermal protection.
    // Keep the benchmark contract and the independent resolution opt-in intact.
    #[cfg(target_os="ios")]
    let cap_consent = settings.automatic || runtime.automatic_cap;
    #[cfg(not(target_os="ios"))]
    let cap_consent = settings.automatic;
    runtime.policy.update(
        elapsed.as_millis().try_into().unwrap_or(u64::MAX),
        cap_consent,
        sample,
    );
    if runtime.policy.level != previous {
        info!("mobile thermal adjustment: {:?}", runtime.policy.level);
    }
}

fn fps_chosen(world: &World) -> String {
    let cap = world.resource::<FramePace>().cap;
    #[cfg(target_os="ios")]
    let cap = if cap == 30 { 30 } else { 60 };
    match cap {
        30 => "30",
        60 => "60",
        _ => CUSTOM,
    }
    .into()
}
fn pick_fps(world: &mut World, value: &str) -> bool {
    let cap = match value {
        "30" => 30,
        "60" => 60,
        _ => return false,
    };
    FrameLimit::for_cap(world, cap).is_some_and(|request| request.take(world))
}
fn thermal_status(world: &World) -> String {
    let runtime = world.resource::<ThermalRuntime>();
    let settings = world.resource::<ThermalSettings>();
    #[cfg(target_os="ios")]
    if runtime.ios_critical { return format!("Critical - {} FPS", runtime_cap(world, world.resource::<FramePace>().cap)); }
    #[cfg(target_os="ios")]
    if runtime.workload.protection_ceiling != 0 { return format!("Thermal protection - {} FPS", runtime_cap(world, world.resource::<FramePace>().cap)); }
    #[cfg(target_os="ios")]
    if runtime.workload.rank>0 { return format!("Thermal workload stage {} - {} FPS",runtime.workload.rank,runtime_cap(world,world.resource::<FramePace>().cap)); }
    if !settings.automatic && !settings.resolution_auto {
        #[cfg(target_os="ios")]
        if runtime.automatic_cap { return "Manual resolution - heat protection on".into(); }
        return "Off - manual settings".into();
    }
    #[cfg(target_os="ios")]
    if runtime.resolution_auto && (runtime.resolution_policy.level != Level::Manual || runtime.sustained.rank>0) {
        return format!("Adaptive resolution - {}; {} FPS", Rendering::from_request(crate::upscaler::effective(world)).map_or(CUSTOM,Rendering::name),runtime_cap(world,world.resource::<FramePace>().cap));
    }
    if runtime.suspended {
        return "Paused - manual settings".into();
    }
    if !runtime.sample.is_some_and(Sample::usable) {
        return "Feedback unavailable - manual settings".into();
    }
    let cap = runtime_cap(world, world.resource::<FramePace>().cap);
    match runtime.policy.level {
        Level::Manual => if cfg!(target_os="ios") && cap!=world.resource::<FramePace>().cap {format!("Monitoring - {cap} FPS")} else {"Monitoring - selected settings".into()},
        level => format!(
            "{} - {cap} FPS; world {}",
            if level == Level::Hot { "Hot" } else { "Warm" },
            Rendering::from_request(crate::upscaler::effective(world))
                .map_or(CUSTOM, Rendering::name)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame_pace::DisplaySync;
    use crate::graphics::{self, MsaaSetting};
    use nvf_play::settings::{GivenSwitches, SettingsFile};

    fn app(supported: bool) -> App {
        let mut app = App::new();
        app.insert_resource(Graphics::preset(graphics::Preset::Vanilla))
            .insert_resource(MsaaSetting(Msaa::Sample8))
            .insert_resource(FramePace {
                sync: DisplaySync::Off,
                cap: 0,
            })
            .insert_resource(crate::fsr::FsrSupport(supported))
            .insert_resource(crate::frame_gen::FrameGeneration {
                kind: crate::frame_gen::FrameGenKind::Off,
            })
            .init_resource::<crate::frame_gen::DlssgFrames>()
            .insert_resource(crate::anti_lag::LatencyReduction {
                on: false,
                by_frame_generation: false,
            })
            .init_resource::<GivenSwitches>();
        crate::settings::register_mobile_test_rows(&mut app);
        register(&mut app);
        app
    }
    fn pick(app: &mut App, key: &str, name: &str) -> bool {
        let i = row(app.world(), key).unwrap();
        settings::pick(app.world_mut(), i, name)
    }
    fn set_cap(app: &mut App, cap: u32) {
        let row = row(app.world(), "frame-cap").unwrap();
        if let Some(choices) = app.world().resource::<Settings>().choices(row) {
            let name = if cap == 0 { "Off".to_string() } else { cap.to_string() };
            assert!((choices.names)(app.world()).contains(&name));
            if (choices.chosen)(app.world()) != name {
                assert!(settings::pick(app.world_mut(), row, &name));
            }
        } else {
            let i = frame_pace::CAPS.iter().position(|&v| v == cap).unwrap();
            assert!(
                settings::set_slider(app.world_mut(), row, choice_part(i, frame_pace::CAPS.len()))
                    .is_some()
            );
        }
    }
    #[test]
    fn mobile_presets_use_real_rows_and_individual_edits_become_custom() {
        let mut app = app(true);
        let bloom = app.world().resource::<Graphics>().bloom;
        assert!(pick(&mut app, PRESET_KEY, "Battery"));
        assert_eq!(app.world().resource::<FramePace>().cap, 30);
        assert_eq!(
            app.world().resource::<Graphics>().upscaler,
            UpscalerChoice::Fsr(UpscaleQuality::Performance)
        );
        assert_eq!(preset_chosen(app.world()), "Battery");
        assert_eq!(
            app.world().resource::<FramePace>().sync,
            DisplaySync::Off,
            "a preset does not replace explicit display sync"
        );
        assert_eq!(
            app.world().resource::<MsaaSetting>().0,
            Msaa::Sample8,
            "AA preference remains available when native rendering returns"
        );
        assert_eq!(app.world().resource::<Graphics>().bloom, bloom);
        set_cap(&mut app, 60);
        assert_eq!(preset_chosen(app.world()), CUSTOM);
        assert!(pick(&mut app, RESOLUTION_KEY, "67% (FSR)"));
        assert_eq!(preset_chosen(app.world()), "Balanced");
        assert!(pick(&mut app, RESOLUTION_KEY, "59% (FSR)"));
        assert_eq!(preset_chosen(app.world()), CUSTOM);
        assert!(pick(&mut app, PRESET_KEY, "Quality"));
        assert_eq!(
            app.world().resource::<Graphics>().upscaler,
            UpscalerChoice::Off
        );
        assert_eq!(app.world().resource::<FramePace>().cap, 60);
    }
    #[test]
    fn unsupported_fsr_refuses_the_whole_preset_before_cap_or_render_changes() {
        let mut app = app(false);
        set_cap(&mut app, 120);
        let preset = row(app.world(), PRESET_KEY).unwrap();
        assert!(
            app.world()
                .resource::<Settings>()
                .choice_unavailable(app.world(), preset, "Battery")
                .is_some()
        );
        assert!(!pick(&mut app, PRESET_KEY, "Battery"));
        assert!(!pick_rendering(app.world_mut(), "50% (FSR)"));
        assert_eq!(app.world().resource::<FramePace>().cap, 120);
        assert_eq!(
            app.world().resource::<Graphics>().upscaler,
            UpscalerChoice::Off
        );
        assert!(
            pick(&mut app, PRESET_KEY, "Quality"),
            "native rendering is still a usable choice"
        );
        assert_eq!(app.world().resource::<FramePace>().cap, 60);
    }
    #[test]
    fn registration_and_saved_alias_names_never_enforce_over_custom_preferences() {
        let mut app = app(true);
        set_cap(&mut app, 120);
        assert!(pick(&mut app, RESOLUTION_KEY, "59% (FSR)"));
        let before = app.world().resource::<Graphics>().upscaler;
        // The same callbacks the shared INI reader calls; an old aggregate name is metadata.
        let settings = app.world().resource::<Settings>();
        let preset = settings
            .choices(settings.index(PRESET_KEY).unwrap())
            .unwrap();
        let rendering = settings
            .choices(settings.index(RESOLUTION_KEY).unwrap())
            .unwrap();
        assert!((preset.load)(app.world_mut(), "Battery"));
        assert!((rendering.load)(app.world_mut(), "50% (FSR)"));
        assert_eq!(app.world().resource::<FramePace>().cap, 120);
        assert_eq!(app.world().resource::<Graphics>().upscaler, before);
        assert_eq!(preset_chosen(app.world()), CUSTOM);
    }
    #[test]
    fn unsupported_stored_request_is_named_as_native_fallback_without_rewriting_it() {
        let mut app = app(false);
        app.world_mut().resource_mut::<Graphics>().upscaler =
            UpscalerChoice::Fsr(UpscaleQuality::Performance);
        app.world_mut().resource_mut::<FramePace>().cap = 30;
        let settings = app.world().resource::<Settings>();
        let r = settings.index(RESOLUTION_KEY).unwrap();
        let p = settings.index(PRESET_KEY).unwrap();
        assert!(
            settings
                .choice_label(app.world(), r, "50% (FSR)")
                .contains("native fallback")
        );
        assert!(
            settings
                .choice_label(app.world(), p, "Battery")
                .contains("native fallback")
        );
        assert_eq!(
            app.world().resource::<Graphics>().upscaler,
            UpscalerChoice::Fsr(UpscaleQuality::Performance)
        );
    }
    #[test]
    fn unknown_or_custom_choice_does_not_mutate_user_settings() {
        let mut app = app(true);
        for name in ["Ludicrous", "Custom", ""] {
            assert!(!pick_preset(app.world_mut(), name));
            assert!(!pick_rendering(app.world_mut(), name));
        }
        assert_eq!(app.world().resource::<FramePace>().cap, 0);
        assert_eq!(
            app.world().resource::<Graphics>().upscaler,
            UpscalerChoice::Off
        );
    }
    #[test]
    fn canonical_preferences_roundtrip_through_ini_despite_stale_mobile_names() {
        let dir =
            std::env::temp_dir().join(format!("nvf-mobile-performance-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("NVForever.ini");
        let mut first = app(true);
        first.insert_resource(SettingsFile(Some(path.clone())));
        assert!(pick(&mut first, PRESET_KEY, "Battery"));
        let saved = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            fnv_install::ini_get(&saved, "Settings", "upscaler"),
            Some("FSR 3.1".into())
        );
        assert_eq!(
            fnv_install::ini_get(&saved, "Settings", "upscaler-quality"),
            Some("Performance".into())
        );
        // Reload only these canonical and aggregate rows. Other settings have global
        // library selectors unrelated to this test and must not be replayed here.
        let focused = format!(
            "[Settings]\n{}",
            [
                "upscaler",
                "upscaler-quality",
                "frame-cap",
                PRESET_KEY,
                RESOLUTION_KEY
            ]
            .into_iter()
            .map(|key| format!(
                "{key}={}\n",
                fnv_install::ini_get(&saved, "Settings", key).unwrap()
            ))
            .collect::<String>()
        );
        std::fs::write(&path, &focused).unwrap();
        let mut loaded = app(true);
        loaded.insert_resource(SettingsFile(Some(path.clone())));
        settings::apply_stored(loaded.world_mut());
        assert_eq!(preset_chosen(loaded.world()), "Battery");
        // A person changes canonical values; aggregate names still say Battery/50%.
        let mut changed = fnv_install::ini_set(&focused, "Settings", "upscaler", "Off");
        let index = frame_pace::CAPS.iter().position(|&v| v == 60).unwrap();
        changed = fnv_install::ini_set(
            &changed,
            "Settings",
            "frame-cap",
            &choice_part(index, frame_pace::CAPS.len()).to_string(),
        );
        std::fs::write(&path, changed).unwrap();
        let mut edited = app(false);
        edited.insert_resource(SettingsFile(Some(path.clone())));
        settings::apply_stored(edited.world_mut());
        assert_eq!(
            edited.world().resource::<Graphics>().upscaler,
            UpscalerChoice::Off
        );
        assert_eq!(edited.world().resource::<FramePace>().cap, 60);
        assert_eq!(preset_chosen(edited.world()), "Quality");
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    fn feedback(app: &mut App, milliseconds: u64, status: i32, headroom: i32) {
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(std::time::Duration::from_millis(milliseconds));
        app.world_mut().resource_mut::<ThermalRuntime>().sample = Some(Sample {
            active: true,
            status,
            headroom_milli: headroom,
            age_ms: 0,
        });
        app.update();
    }
    fn automatic(app: &mut App) {
        let row = row(app.world(), "mobile-thermal-auto").unwrap();
        assert_eq!(settings::flip(app.world_mut(), row), Some(true));
    }
    #[test]
    fn combined_app_thermal_adjustment_changes_real_upscaler_status_but_not_requested_settings() {
        let mut app = app(true);
        app.add_systems(Update, crate::upscaler::follow_request);
        assert!(pick(&mut app, PRESET_KEY, "Balanced"));
        feedback(&mut app, 0, 3, 1100);
        assert_eq!(
            runtime_cap(app.world(), 60),
            60,
            "no consent: no automatic limit"
        );
        assert_eq!(
            app.world()
                .resource::<crate::upscaler::UpscalerStatus>()
                .effective(),
            UpscalerChoice::Fsr(UpscaleQuality::Quality)
        );
        automatic(&mut app);
        feedback(&mut app, 1, 3, 1100);
        assert_eq!(runtime_cap(app.world(), 60), 30);
        assert_eq!(
            app.world()
                .resource::<crate::upscaler::UpscalerStatus>()
                .effective(),
            UpscalerChoice::Fsr(UpscaleQuality::Performance)
        );
        assert_eq!(app.world().resource::<FramePace>().cap, 60);
        assert_eq!(
            app.world().resource::<Graphics>().upscaler,
            UpscalerChoice::Fsr(UpscaleQuality::Quality)
        );
        assert_eq!(preset_chosen(app.world()), "Balanced");
        assert_eq!(
            app.world()
                .resource::<ThermalRuntime>()
                .render_request(UpscalerChoice::Off, true),
            UpscalerChoice::Off,
            "native never automatically enables FSR"
        );
        let dlss = UpscalerChoice::Dlss(UpscaleQuality::Quality);
        assert_eq!(
            app.world()
                .resource::<ThermalRuntime>()
                .render_request(dlss, true),
            dlss,
            "desktop backend choices are preserved"
        );
        app.world_mut().resource_mut::<crate::fsr::FsrSupport>().0 = false;
        app.update();
        assert_eq!(
            app.world()
                .resource::<crate::upscaler::UpscalerStatus>()
                .effective(),
            UpscalerChoice::Off,
            "unsupported FSR uses the existing native fallback"
        );
        assert_eq!(
            runtime_cap(app.world(), 60),
            30,
            "FPS adjustment remains usable without FSR"
        );
        app.world_mut().resource_mut::<crate::fsr::FsrSupport>().0 = true;
        assert!(pick(&mut app, "mobile-fps", "30"));
        assert!(pick(&mut app, RESOLUTION_KEY, "50% (FSR)"));
        feedback(&mut app, 1, 3, 1100);
        feedback(&mut app, 1, 0, 600);
        for _ in 0..60 {
            feedback(&mut app, 1000, 0, 600);
        }
        feedback(&mut app, 1, 0, 600);
        for _ in 0..60 {
            feedback(&mut app, 1000, 0, 600);
        }
        assert_eq!(
            app.world().resource::<ThermalRuntime>().policy.level,
            Level::Manual
        );
        assert_eq!(
            app.world().resource::<FramePace>().cap,
            30,
            "recovery honors the latest manual selection"
        );
        assert_eq!(
            app.world().resource::<Graphics>().upscaler,
            UpscalerChoice::Fsr(UpscaleQuality::Performance)
        );
    }
    #[test]
    fn combined_app_lifecycle_clears_override_and_focus_cannot_resume_suspended_activity() {
        let mut app = app(true);
        automatic(&mut app);
        set_cap(&mut app, 60);
        feedback(&mut app, 0, 3, -1);
        assert_eq!(runtime_cap(app.world(), 60), 30);
        app.world_mut()
            .write_message(bevy::window::AppLifecycle::Suspended);
        app.world_mut().write_message(bevy::window::WindowFocused {
            window: Entity::PLACEHOLDER,
            focused: true,
        });
        app.update();
        assert_eq!(runtime_cap(app.world(), 60), 60);
        assert!(app.world().resource::<ThermalRuntime>().suspended);
        app.world_mut()
            .write_message(bevy::window::AppLifecycle::Running);
        app.update();
        assert_eq!(
            runtime_cap(app.world(), 60),
            60,
            "resume needs new feedback"
        );
        feedback(&mut app, 1, 2, -1);
        feedback(&mut app, 4999, 2, -1);
        assert_eq!(
            runtime_cap(app.world(), 60),
            60,
            "warm hysteresis restarts after lifecycle boundary"
        );
        feedback(&mut app, 1, 2, -1);
        assert_eq!(runtime_cap(app.world(), 60), 45);
    }
    #[test]
    fn consent_roundtrip_keeps_canonical_settings_during_hot_feedback() {
        let dir =
            std::env::temp_dir().join(format!("nvf-thermal-settings-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("NVForever.ini");
        let mut app = app(true);
        app.insert_resource(SettingsFile(Some(path.clone())));
        assert!(pick(&mut app, PRESET_KEY, "Balanced"));
        automatic(&mut app);
        feedback(&mut app, 0, 3, 1100);
        // Actual manual edits write settings; reselecting 60 would intentionally be a no-op.
        // The final write must persist the latest baseline, not the hot override.
        assert!(pick(&mut app, "mobile-fps", "30"));
        assert!(pick(&mut app, "mobile-fps", "60"));
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            fnv_install::ini_get(&text, "Settings", "mobile-thermal-auto").as_deref(),
            Some("1")
        );
        assert_eq!(
            fnv_install::ini_get(&text, "Settings", "mobile-performance").as_deref(),
            Some("Balanced")
        );
        let mut loaded = self::app(false);
        loaded.insert_resource(SettingsFile(Some(path.clone())));
        settings::apply_stored(loaded.world_mut());
        assert!(loaded.world().resource::<ThermalSettings>().automatic);
        assert_eq!(loaded.world().resource::<FramePace>().cap, 60);
        assert_eq!(
            loaded.world().resource::<Graphics>().upscaler,
            UpscalerChoice::Fsr(UpscaleQuality::Quality)
        );
        assert_eq!(
            runtime_cap(loaded.world(), 60),
            60,
            "no old thermal level is persisted"
        );
        assert_eq!(
            loaded
                .world()
                .resource::<ThermalRuntime>()
                .render_request(UpscalerChoice::Off, true),
            UpscalerChoice::Off
        );
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn canonical_frame_limit_positive_precedes_mobile_list_aliases_and_same_cap_noop() {
        let mut app = app(true);
        let cap = row(app.world(), "frame-cap").unwrap();
        let choices = app.world().resource::<Settings>().choices(cap)
            .expect("the integrated Main provider is the actual named frame-limit list");
        assert_eq!((choices.names)(app.world()), ["Off", "30", "60", "90", "120", "144"]);
        assert!(settings::pick(app.world_mut(), cap, "30"), "canonical provider positive first");
        assert_eq!(app.world().resource::<FramePace>().cap, 30);
        assert!(pick(&mut app, "mobile-fps", "60"));
        assert_eq!(app.world().resource::<FramePace>().cap, 60);
        assert!(pick_fps(app.world_mut(), "60"), "an unchanged canonical cap succeeds without another write");
        assert!(pick_preset(app.world_mut(), "Quality"), "native preset also accepts the unchanged named cap");
        assert_eq!(preset_chosen(app.world()), "Quality");
        assert_eq!(app.world().resource::<Graphics>().upscaler, UpscalerChoice::Off);
        assert_eq!(app.world().resource::<FramePace>().sync, DisplaySync::Off);
        assert_eq!(app.world().resource::<MsaaSetting>().0, Msaa::Sample8);
    }

    #[test]
    fn canonical_frame_limit_disabled_and_unavailable_refuse_before_preset_render_changes() {
        let mut app = app(true);
        settings::set_disabled_status(&mut app, "frame-cap", |_| Some("Managed for this test"));
        assert!(!pick_preset(app.world_mut(), "Battery"));
        assert!(!pick_fps(app.world_mut(), "60"));
        assert_eq!(app.world().resource::<FramePace>().cap, 0);
        assert_eq!(app.world().resource::<Graphics>().upscaler, UpscalerChoice::Off);
        let mut app = self::app(true);
        settings::set_choice_unavailable(&mut app, "frame-cap", |_, name| (name == "30").then(|| "Managed for this test".into()));
        assert!(!pick_preset(app.world_mut(), "Battery"));
        assert!(!pick_fps(app.world_mut(), "30"));
        assert_eq!(app.world().resource::<FramePace>().cap, 0);
        assert_eq!(app.world().resource::<Graphics>().upscaler, UpscalerChoice::Off);
        assert!(pick_fps(app.world_mut(), "60"));
        assert_eq!(app.world().resource::<FramePace>().cap, 60);
        assert!(!pick_fps(app.world_mut(), "Custom"));
        assert!(!pick_fps(app.world_mut(), "not a limit"));
        assert_eq!(app.world().resource::<FramePace>().cap, 60);
    }

    #[test]
    fn canonical_old_numeric_limit_loads_and_named_limit_saves_beside_stale_mobile_aliases() {
        struct File(PathBuf);
        impl Drop for File {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
                let _ = std::fs::remove_dir(self.0.parent().unwrap());
            }
        }
        use std::path::PathBuf;
        let dir = std::env::temp_dir().join(format!("nvf-mobile-list-limit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let file = File(dir.join("NVForever.ini"));
        let input = "[Settings]\nframe-cap=0.2\nmobile-performance=Battery\nmobile-resolution=50% (FSR)\n[Unrelated]\nkeep=yes\n";
        std::fs::write(&file.0, input).unwrap();
        let mut loaded = app(false);
        loaded.insert_resource(SettingsFile(Some(file.0.clone())));
        settings::apply_stored(loaded.world_mut());
        assert_eq!(loaded.world().resource::<FramePace>().cap, 30);
        assert_eq!(loaded.world().resource::<Graphics>().upscaler, UpscalerChoice::Off,
            "stale mobile aggregate names are metadata, not commands during restore");
        assert_eq!(std::fs::read_to_string(&file.0).unwrap(), input, "reading never rewrites the old profile");
        assert!(pick(&mut loaded, "mobile-fps", "60"));
        let text = std::fs::read_to_string(&file.0).unwrap();
        assert_eq!(fnv_install::ini_get(&text, "Settings", "frame-cap").as_deref(), Some("60"));
        assert_eq!(fnv_install::ini_get(&text, "Unrelated", "keep").as_deref(), Some("yes"));
        let mut fresh = app(false);
        fresh.insert_resource(SettingsFile(Some(file.0.clone())));
        settings::apply_stored(fresh.world_mut());
        assert_eq!(fresh.world().resource::<FramePace>().cap, 60);
        assert_eq!(fresh.world().resource::<Graphics>().upscaler, UpscalerChoice::Off);
    }

    #[test]
    fn mobile_registered_notes_stay_within_the_two_hundred_character_budget() {
        let app = app(true);
        let settings = app.world().resource::<Settings>();
        for key in [PRESET_KEY, RESOLUTION_KEY, "mobile-fps", "mobile-thermal-auto", "mobile-thermal-status"] {
            let setting = &settings.list()[settings.index(key).unwrap()];
            assert!(settings::note_over_budget(setting.note).is_none(), "{key}: {:?}", settings::note_over_budget(setting.note));
            assert!(setting.note.chars().count() <= 200, "{key}: {} chars", setting.note.chars().count());
        }
        let auto = &settings.list()[settings.index("mobile-thermal-auto").unwrap()];
        assert!(auto.note.chars().count() <= 120, "mobile-thermal-auto should fit cleanly within two lines: {} chars", auto.note.chars().count());
    }
}
