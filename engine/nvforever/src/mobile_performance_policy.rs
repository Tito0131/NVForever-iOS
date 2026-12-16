//! Session-only policy; no engine/settings dependencies, shared with the CPU replay tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Level {
    #[default]
    Manual,
    Warm,
    Hot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Sample {
    pub active: bool,
    pub status: i32,
    pub headroom_milli: i32,
    pub age_ms: u64,
}

impl Sample {
    #[cfg(any(target_os = "android", test))]
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() > 40 {
            return None;
        }
        let mut parts = text.split(',');
        let active = match parts.next()? {
            "0" => false,
            "1" => true,
            _ => return None,
        };
        let status = parts.next()?.parse().ok()?;
        let headroom_milli = parts.next()?.parse().ok()?;
        let age_ms = parts.next()?.parse().ok()?;
        if parts.next().is_some()
            || !(-1..=6).contains(&status)
            || !(-1..=10000).contains(&headroom_milli)
        {
            return None;
        }
        Some(Self {
            active,
            status,
            headroom_milli,
            age_ms,
        })
    }
    pub fn usable(self) -> bool {
        self.active && self.age_ms <= 25_000 && (self.status >= 0 || self.headroom_milli >= 0)
    }
    fn desired(self) -> Level {
        if self.status >= 3 || self.headroom_milli >= 1000 {
            Level::Hot
        } else if self.status >= 2 || self.headroom_milli >= 800 {
            Level::Warm
        } else {
            Level::Manual
        }
    }
    fn cool(self) -> bool {
        self.status <= 1 && (self.headroom_milli < 0 || self.headroom_milli < 650)
    }
}

// Automatic iOS workload must be paced before thermal pressure rises.
// This is a ceiling, never a floor; retain explicit lower caps.
#[cfg(any(target_os="ios", test))]
pub(super) fn sustained_gameplay_cap(requested: u32) -> u32 {
    if requested == 0 { 60 } else { requested.min(60) }
}

// Apple Nominal/Fair/Serious/Critical -> shared policy status. Fair is
// monitoring only, while Serious immediately requests reduced workload.
#[cfg(any(target_os="ios", test))]
pub(super) fn ios_status(state: usize) -> i32 {
    match state { 0=>0, 1=>1, 2=>3, _=>6 }
}

// Fair is not a frame-cap event. For opt-in resolution adaptation only,
// sustained Fair is Warm; recovery requires a full Nominal minute.
#[cfg(any(target_os="ios", test))]
pub(super) fn ios_resolution_sample(mut sample: Sample) -> Sample {
    if sample.status == 1 { sample.status = 2; }
    sample
}

#[derive(Clone, Debug, Default)]
pub(super) struct Policy {
    pub level: Level,
    warm_since: Option<u64>,
    cool_since: Option<u64>,
    last_time: Option<u64>,
}

impl Policy {
    pub fn update(&mut self, now_ms: u64, consent: bool, sample: Option<Sample>) {
        if self.last_time.is_some_and(|last| now_ms < last) {
            *self = Self::default();
        }
        if self
            .last_time
            .is_some_and(|last| now_ms.saturating_sub(last) > 25_000)
        {
            // A foreground stall is not evidence of continuous warming/cooling.
            self.warm_since = None;
            self.cool_since = None;
        }
        self.last_time = Some(now_ms);
        let Some(sample) = sample.filter(|s| consent && s.usable()) else {
            *self = Self {
                last_time: Some(now_ms),
                ..Self::default()
            };
            return;
        };
        let desired = sample.desired();
        if desired == Level::Hot {
            self.level = Level::Hot;
            self.warm_since = None;
            self.cool_since = None;
        } else if desired == Level::Warm {
            self.cool_since = None;
            if self.level == Level::Manual {
                let since = *self.warm_since.get_or_insert(now_ms);
                if now_ms.saturating_sub(since) >= 5_000 {
                    self.level = Level::Warm;
                    self.warm_since = None;
                }
            }
        } else {
            self.warm_since = None;
            if sample.cool() && self.level != Level::Manual {
                let since = *self.cool_since.get_or_insert(now_ms);
                if now_ms.saturating_sub(since) >= 60_000 {
                    self.level = match self.level {
                        Level::Hot => Level::Warm,
                        _ => Level::Manual,
                    };
                    self.cool_since = None;
                }
            } else {
                self.cool_since = None;
            }
        }
    }
    pub fn cap(&self, requested: u32) -> u32 {
        let temporary = match self.level {
            Level::Manual => return requested,
            Level::Warm => 45,
            Level::Hot => 30,
        };
        if requested == 0 {
            temporary
        } else {
            requested.min(temporary)
        }
    }
    // Legacy iOS cap retained for policy replay tests. Runtime iOS now
    // uses ThermalWorkload as its single thermal pacing authority.
    #[cfg(test)]
    pub fn ios_cap(&self, requested: u32) -> u32 {
        if self.level != Level::Hot { return requested; }
        if requested == 0 { 45 } else { requested.min(45) }
    }
    /// Rank 0=native AA, 1=67%, 2=59%, 3=50%, 4=33%. Never increases workload.
    pub fn fsr_rank(&self, requested: u8) -> u8 {
        requested.max(match self.level {
            Level::Manual => 0,
            Level::Warm => 2,
            Level::Hot => 3,
        })
    }
}

/// Mobile-only session workload floor. The saved resolution remains the
/// baseline. Frame feedback measures foreground update cadence, not GPU time.
#[cfg(any(target_os="ios",test))]
#[derive(Clone, Debug, Default)]
pub(super) struct Sustained {
    pub rank: u8,
    pub fps: Option<f32>,
    pub fair_ms: u64,
    window_ms: f64,
    window_frames: u32,
    last_target: Option<u32>,
    last_status: Option<i32>,
    adaptation_enabled: bool,
    last_ms: Option<u64>,
    last_change: Option<u64>,
    cool_since: Option<u64>,
}
#[cfg(any(target_os="ios",test))]
impl Sustained {
    pub fn update(&mut self, now: u64, delta_ms: f64, enabled: bool, gameplay: bool,
                  status: Option<i32>, baseline: u8, cap: u32) {
        let Some(status)=status else {
            *self=Self::default();
            return;
        };
        // Cadence measurement is independent of consent to change resolution.
        // Manual mode always has zero adaptive rank, but still reports fresh
        // foreground update FPS. Reset the observation when switching policy.
        let adaptation_changed=self.adaptation_enabled!=enabled;
        self.adaptation_enabled=enabled;
        if !enabled {
            self.rank=0;
            self.last_change=None;
            self.cool_since=None;
        }
        let target=sustained_gameplay_cap(cap);
        let target_changed=self.last_target.replace(target)!=Some(target);
        let status_changed=self.last_status.replace(status)!=Some(status);
        if target_changed || status_changed || adaptation_changed {
            // A deliberate change in the admission ceiling invalidates the
            // old cadence window, not the observed thermal workload floor.
            self.window_ms=0.0;
            self.window_frames=0;
            self.fps=None;
            self.cool_since=None;
        }
        let gap=self.last_ms.replace(now).map_or(0, |last| now.saturating_sub(last));
        if gap>5000 {
            self.fair_ms=0;
            self.cool_since=None;
            self.window_ms=0.0;
            self.window_frames=0;
            self.fps=None;
        }
        if status==1 {
            self.fair_ms=self.fair_ms.saturating_add(gap.min(2000));
        } else {
            self.fair_ms=0;
        }
        let thermal_floor=if status>=3 {4} else if self.fair_ms>=30000 {4}
            else if self.fair_ms>=15000 {3} else if self.fair_ms>=5000 {2} else {0};
        if enabled && thermal_floor>self.rank {
            self.rank=thermal_floor;
            self.last_change=Some(now);
            self.cool_since=None;
            self.window_ms=0.0;
            self.window_frames=0;
        }
        // Do not interpret loading, menus, suspension or long interrupted
        // updates as continuous gameplay. Keep thermal pressure's floor.
        if !gameplay || !delta_ms.is_finite() || delta_ms<=0.0 || delta_ms>500.0 {
            self.window_ms=0.0;
            self.window_frames=0;
            self.cool_since=None;
            self.fps=None;
            return;
        }
        self.window_ms+=delta_ms;
        self.window_frames+=1;
        if self.window_ms<5000.0 { return; }
        let fps=self.window_frames as f32*1000.0/self.window_ms as f32;
        self.fps=Some(fps);
        self.window_ms=0.0;
        self.window_frames=0;
        if !enabled { return; }
        let target=target as f32;
        if fps<target*0.90 {
            self.cool_since=None;
            let effective=self.rank.max(baseline);
            if effective<4 && self.last_change.is_none_or(|last|now.saturating_sub(last)>=8000) {
                self.rank=effective+1;
                self.last_change=Some(now);
            }
        } else if status==0 && fps>=target*0.95 && self.rank>0 {
            let since=*self.cool_since.get_or_insert(now);
            if now.saturating_sub(since)>=60000 {
                self.rank=self.rank.saturating_sub(1);
                self.last_change=Some(now);
                self.cool_since=None;
            }
        } else {
            self.cool_since=None;
        }
    }
    #[cfg(test)]
    pub fn ceiling(&self, requested: u32) -> u32 {
        sustained_gameplay_cap(requested)
    }
}

// Independent workload controller for fixed AND automatic resolution.
// Fair is a signal to reduce discretionary work now, not a temperature
// reading. Durations are engineering defaults, not Apple thresholds.
#[cfg(any(target_os="ios",test))]
#[derive(Clone, Debug, Default)]
pub(super) struct ThermalWorkload {
    // Workload rank controls discretionary work, never the gameplay cap.
    pub rank: u8,
    pub protection_ceiling: u32,
    pub protection_transitions: u64,
    pub pressure_escalations: u64,
    pub quiet_recoveries: u64,
    pub thermal_floor_escalations: u64,
    pub fair_ms: u64,
    pub serious_ms: u64,
    pub high_windows: u8,
    pub low_windows: u8,
    pub pressure_active: bool,
    pub cpu_cores: Option<f64>,
    pub graph_ms: Option<f64>,
    complete_quiet_windows: u8,
    last: Option<(u64,i32)>,
    cool_since: Option<u64>,
    recovery_trial: Option<(u8,u64)>,
    pub recovery_rollbacks: u64,
    pub recovery_confirmed: u64,
    pub recovery_interrupted: u64,
    recovery_backoff: bool,
}
#[cfg(any(target_os="ios",test))]
impl ThermalWorkload {
    // Retain the safety level across backgrounding or missing feedback.
    // No unobserved time may count toward escalation or cooling.
    fn abort_recovery(&mut self, pressure: bool) {
        if let Some((previous_rank,_))=self.recovery_trial.take() {
            self.rank=self.rank.max(previous_rank);
            self.cool_since=None;
            if pressure {
                self.recovery_rollbacks=self.recovery_rollbacks.saturating_add(1);
                self.recovery_backoff=true;
            } else {
                self.recovery_interrupted=self.recovery_interrupted.saturating_add(1);
            }
        }
    }
    pub fn recovery_state(&self)->(bool,bool) {
        (self.recovery_trial.is_some(),self.recovery_backoff)
    }
    pub fn interrupt(&mut self) {
        self.abort_recovery(false);
        self.last=None;
        self.cool_since=None;
        self.fair_ms=0;
        self.serious_ms=0;
        self.clear_pressure();
    }
    pub fn clear_pressure(&mut self) {
        self.high_windows=0; self.low_windows=0; self.pressure_active=false;
        self.cpu_cores=None; self.graph_ms=None;
        self.complete_quiet_windows=0;
    }
    // New cap/state invalidates comparisons but is not evidence of cooling.
    pub fn restart_pressure_window(&mut self) {
        self.abort_recovery(false);
        self.high_windows=0;
        self.low_windows=0;
        self.complete_quiet_windows=0;
        self.cpu_cores=None;
        self.graph_ms=None;
        self.cool_since=None;
    }
    // At the gameplay target, require confirmed GPU pressure. Active OS
    // thermal protection can also use bounded queue pacing immediately.
    pub fn pace_graph(&self, cap:u32, status:i32)->bool {
        // The HAL only sleeps if two real submissions remain outstanding,
        // and abandons the wait after 8 ms. During OS protection avoid
        // running ahead even before fresh measurements are available.
        if status >= 3 {
            return self.protection_ceiling != 0 && (20..=45).contains(&cap);
        }
        cap==60 && status<=1 && self.rank>=2 && self.pressure_active
            && self.graph_ms.is_some_and(|v|v>=1000.0/60.0*0.70)
    }
    // Five-second, foreground-only observations. Aggregate process CPU
    // occupancy is not serial CPU frame time; the graph span is only a
    // sampled submission, not whole-frame GPU time or utilization.
    // These are calibration defaults, not Apple temperature limits.
    pub fn observe_pressure(&mut self, cpu:Option<f64>, gpu:Option<f64>, cap:u32, status:i32) {
        self.cpu_cores=cpu.filter(|v|v.is_finite() && *v>=0.0);
        self.graph_ms=gpu.filter(|v|v.is_finite() && *v>0.0);
        if self.cpu_cores.is_none() && self.graph_ms.is_none() {
            self.abort_recovery(false);
            // Missing measurements are not cooling. Keep the pressure latch
            // until the required valid quiet windows arrive.
            self.high_windows=0;
            self.low_windows=0;
            self.complete_quiet_windows=0;
            self.cool_since=None;
            return;
        }
        let frame_budget=1000.0/f64::from(cap.clamp(20,60));
        let high=self.cpu_cores.is_some_and(|v|v>=1.25)
            || self.graph_ms.is_some_and(|v|v>=frame_budget*0.70);
        let complete=self.cpu_cores.is_some() && self.graph_ms.is_some();
        let low=self.cpu_cores.is_none_or(|v|v<=1.05)
            && self.graph_ms.is_none_or(|v|v<=frame_budget*0.55);
        // High and intermediate activity cannot contribute to the quiet
        // recovery interval, even before the pressure debounce latches.
        if high || !low { self.cool_since=None; }
        if high {
            self.high_windows=self.high_windows.saturating_add(1);
            self.low_windows=0;
        } else {
            self.high_windows=0;
            // With only one valid signal, require twice as many quiet windows.
            // A middle-band sample cannot count as low pressure.
            self.low_windows=if low {self.low_windows.saturating_add(1)} else {0};
        }
        self.complete_quiet_windows=if complete && low && !high {
            self.complete_quiet_windows.saturating_add(1)
        } else {0};
        if self.high_windows>=3 {self.pressure_active=true;}
        if self.complete_quiet_windows>=2 || self.low_windows>=4 {self.pressure_active=false;}
        if self.recovery_trial.is_some() && (status!=0 || self.pressure_active) {
            self.abort_recovery(true);
        }
        if self.pressure_active {
            // Telemetry alone may only trim discretionary work at 60 FPS.
            // Only Serious/Critical OS states may trigger a gameplay cap.
            // The highest discretionary tier is available before the OS
            // throttles. Sustained high samples are a reason to trim work,
            // never to lower the requested frame cap or world resolution.
            let floor=if (status==1 && self.high_windows>=12)
                || (status==0 && self.high_windows>=24) {4}
                else if (status==1 && self.high_windows>=6)
                || (status==0 && self.high_windows>=12) {3}
                else if status==1 || (status==0 && self.high_windows>=6) {2}
                else if status==0 {1} else {0};
            if floor>self.rank {
                self.rank=floor;
                self.pressure_escalations=self.pressure_escalations.saturating_add(1);
                self.cool_since=None;
            }
        }
    }
    pub fn update(&mut self, now:u64, enabled:bool, status:Option<i32>) {
        if !enabled { *self=Self::default(); return; }
        let Some(status)=status else {
            // Unlike an explicit lifecycle boundary, a missing reading
            // is not permission to clear confirmed pressure.
            self.last=None;
            self.fair_ms=0;
            self.serious_ms=0;
            self.restart_pressure_window();
            return;
        };
        let previous=self.last;
        let gap=previous.filter(|(last,s)|*s==status && now>=*last && now-*last<=5000)
            .map_or(0,|(last,_)|now-last);
        if previous.is_none_or(|(last,s)|s!=status || now<last || now-last>5000) {
            self.cool_since=None;
            self.fair_ms=0;
            self.serious_ms=0;
        }
        if status!=0 { self.abort_recovery(true); }
        else if previous.is_some_and(|(last,_)|now<last || now-last>5000) {
            self.abort_recovery(false);
        }
        self.last=Some((now,status));
        if status==1 { self.fair_ms=self.fair_ms.saturating_add(gap); }
        if status>=3 { self.serious_ms=self.serious_ms.saturating_add(gap); }
        // Only fresh OS thermal feedback owns the gameplay ceiling.
        // Missing readings and lifecycle interruptions retain protection.
        // Release the ceiling immediately on Fair/Nominal, but keep the
        // strongest attained workload tier until measured quiet recovery.
        let ceiling=if status>=6 || self.serious_ms>=60_000 {30}
            else if status>=3 {
                // A polling gap or Critical -> Serious transition is not
                // evidence that a previously required 30 FPS ceiling is safe to lift.
                if self.protection_ceiling==30 {30} else {45}
            } else if matches!(status,0|1) {0} else {self.protection_ceiling};
        if self.protection_ceiling!=ceiling {
            self.protection_ceiling=ceiling;
            self.protection_transitions=self.protection_transitions.saturating_add(1);
        }
        // Fair can persist despite moderate measured graph time. Treat
        // sustained OS feedback as independent evidence of inadequate power
        // headroom, rather than waiting for a frame-budget miss. Keep tier 4
        // across recovery; the cap is independent and releases immediately.
        let floor=if status>=3 || self.fair_ms>=90_000 {4}
            else if status==1 && self.fair_ms>=45_000 {3}
            else if status==1 && self.fair_ms>=30_000 {2}
            else if status==1 {1}
            else {0};
        if floor>self.rank {
            self.rank=floor;
            self.thermal_floor_escalations=self.thermal_floor_escalations.saturating_add(1);
            self.cool_since=None;
        }
        // Recovery of discretionary work is evaluated after the newest
        // workload observation, independently of the OS safety ceiling.
        if status!=0 || (self.rank==0 && self.recovery_trial.is_none()) || self.pressure_active { self.cool_since=None; }
    }

    /// Called only for a newly completed foreground measurement window.
    /// A quiet latch alone (or a stale sample) is not evidence of cooling.
    pub fn recover_discretionary(&mut self, now:u64, status:i32) {
        let quiet=self.complete_quiet_windows>=2 || self.low_windows>=4;
        if let Some((_,started))=self.recovery_trial {
            if status!=0 || self.pressure_active {
                self.abort_recovery(true);
            } else if quiet {
                let since=*self.cool_since.get_or_insert(now);
                if now.saturating_sub(started)>=120_000 && now.saturating_sub(since)>=120_000 {
                    self.recovery_trial=None;
                    self.recovery_confirmed=self.recovery_confirmed.saturating_add(1);
                    self.recovery_backoff=false;
                    self.cool_since=Some(now);
                }
            } else { self.cool_since=None; }
            return;
        }
        if status==0 && self.rank>0 && !self.pressure_active && quiet {
            let since=*self.cool_since.get_or_insert(now);
            let required=if self.recovery_backoff {300_000} else {120_000};
            if now.saturating_sub(since)>=required {
                let previous=self.rank;
                self.rank-=1;
                self.recovery_trial=Some((previous,now));
                self.quiet_recoveries=self.quiet_recoveries.saturating_add(1);
                self.cool_since=Some(now);
            }
        } else { self.cool_since=None; }
    }
    pub fn cap(&self, requested:u32)->u32 {
        let ceiling=self.protection_ceiling;
        if ceiling==0 {requested} else if requested==0 {ceiling} else {requested.min(ceiling)}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn reading(status: i32, headroom: i32) -> Option<Sample> {
        Some(Sample {
            active: true,
            status,
            headroom_milli: headroom,
            age_ms: 0,
        })
    }
    #[test]
    fn persistent_nominal_pressure_escalates_without_capping_or_changing_resolution() {
        let mut p=ThermalWorkload::default();
        for _ in 0..5 { p.observe_pressure(Some(1.4),Some(13.0),60,0); }
        assert_eq!(p.rank,1);
        assert!(!p.pace_graph(60,0));
        p.observe_pressure(Some(1.4),Some(13.0),60,0);
        assert_eq!(p.rank,2);
        assert_eq!(p.cap(60),60);
        assert!(p.pace_graph(60,0));
        assert!(!p.pace_graph(45,0));
        p.restart_pressure_window();
        assert!(p.pressure_active);
        assert!(!p.pace_graph(60,1));
        p.observe_pressure(Some(0.9),None,60,1);
        p.observe_pressure(Some(0.9),Some(8.0),60,1);
        assert!(p.pressure_active,"one complete quiet window cannot clear mixed evidence");
        p.observe_pressure(Some(0.9),Some(8.0),60,1);
        assert!(!p.pressure_active);
    }
    #[test]
    fn thermal_cap_preserves_manual_limits_and_requires_confirmed_recovery() {
        let mut p=ThermalWorkload::default();
        p.update(0,true,Some(6));
        assert_eq!(p.rank,4);
        for cap in [20,30,45,60] {assert_eq!(p.cap(cap),cap.min(30));}
        p.update(2000,true,None);
        assert_eq!(p.rank,4);
        p.interrupt();
        p.update(200_000,true,None);
        assert_eq!(p.cap(60),30,"suspension or missing feedback cannot release safety");
        p.update(201_000,true,Some(3));
        assert_eq!(p.cap(60),30,"Serious after an interrupted measurement must not release the existing ceiling");
        p.update(202_000,true,Some(1));
        assert_eq!(p.rank,4);
        for cap in [20,30,45,60] {assert_eq!(p.cap(cap),cap);}
        p.update(204_000,true,Some(3));
        assert_eq!(p.cap(60),45,"a new serious event immediately reapplies safety");
        p.update(206_000,true,Some(0));
        assert_eq!(p.cap(60),60,"nominal also releases the safety cap");
    }
    #[test]
    fn serious_protection_prevents_graph_run_ahead_without_inventing_pressure() {
        let mut p=ThermalWorkload::default();
        p.update(0,true,Some(3));
        assert!(p.pace_graph(45,3));
        assert!(p.pace_graph(30,3));
        assert!(p.pace_graph(20,3));
        assert!(!p.pace_graph(60,3));
        p.update(2000,true,Some(1));
        assert_eq!(p.cap(60),60);
        assert!(!p.pace_graph(60,1));
        p.update(4000,true,Some(6));
        assert!(p.pace_graph(20,6));
    }
    #[test]
    fn missing_os_status_preserves_confirmed_pressure_but_not_stale_gpu_pacing() {
        let mut p=ThermalWorkload::default();
        for _ in 0..6 { p.observe_pressure(Some(1.4),Some(13.0),60,0); }
        assert!(p.pace_graph(60,0));
        p.update(1000,true,None);
        assert!(p.pressure_active);
        assert_eq!(p.rank,2);
        assert!(!p.pace_graph(60,0));
        for t in (2000..=140000).step_by(2000) { p.update(t,true,Some(0)); }
        assert_eq!(p.rank,2);
    }
    #[test]
    fn missing_workload_samples_do_not_clear_confirmed_pressure() {
        let mut p=ThermalWorkload::default();
        for _ in 0..3 {p.observe_pressure(Some(1.4),Some(12.0),60,0);}
        assert!(p.pressure_active);
        p.observe_pressure(None,None,60,0);
        assert!(p.pressure_active);
        for t in (0..=140_000).step_by(2000) {p.update(t,true,Some(0));}
        assert_eq!(p.rank,1);
        for _ in 0..2 {p.observe_pressure(Some(0.9),Some(8.0),60,0);}
        assert!(!p.pressure_active);
    }
    #[test]
    fn measured_pressure_is_debounced_and_never_caps_nominal_fps() {
        let mut p=ThermalWorkload::default();
        for _ in 0..2 {p.observe_pressure(Some(1.4),Some(12.0),60,0);}
        assert_eq!(p.rank,0);
        p.observe_pressure(Some(1.4),Some(12.0),60,0);
        assert_eq!(p.rank,1);assert_eq!(p.cap(60),60);
        for t in (0..=140_000).step_by(2000) {p.update(t,true,Some(0));}
        assert_eq!(p.rank,1);
        p.observe_pressure(Some(0.9),Some(8.0),60,0);
        assert!(p.pressure_active);
        p.observe_pressure(Some(0.9),Some(8.0),60,0);
        assert!(!p.pressure_active);
        for t in (142_000..=262_000).step_by(5000) {
            p.update(t,true,Some(0));
            p.observe_pressure(Some(0.9),Some(8.0),60,0);
            p.recover_discretionary(t,0);
        }
        assert_eq!(p.rank,0);
        p.observe_pressure(None,None,60,0);
        assert_eq!(p.high_windows,0);
    }
    #[test]
    fn recovery_trial_rolls_back_on_reheat_without_capping_fair() {
        let mut p=ThermalWorkload::default();
        p.rank=2;
        for t in (0..=130_000).step_by(5000) {
            p.update(t,true,Some(0));
            p.observe_pressure(Some(0.9),Some(8.0),60,0);
            p.recover_discretionary(t,0);
        }
        assert_eq!(p.rank,1);
        assert!(p.recovery_state().0);
        p.update(132_000,true,Some(1));
        assert_eq!(p.rank,2);
        assert_eq!(p.cap(60),60);
        assert_eq!(p.recovery_rollbacks,1);
        assert_eq!(p.recovery_state(),(false,true));
    }
    #[test]
    fn interrupted_recovery_is_not_thermal_recurrence() {
        let mut p=ThermalWorkload::default();
        p.rank=1;
        for t in (0..=130_000).step_by(5000) {
            p.update(t,true,Some(0));
            p.observe_pressure(Some(0.9),Some(8.0),60,0);
            p.recover_discretionary(t,0);
        }
        assert_eq!(p.rank,0);
        p.restart_pressure_window();
        assert_eq!(p.rank,1);
        assert_eq!(p.recovery_interrupted,1);
        assert_eq!(p.recovery_rollbacks,0);
    }
    #[test]
    fn recovery_to_zero_confirms_after_another_quiet_interval() {
        let mut p=ThermalWorkload::default();
        p.rank=1;
        for t in (0..=250_000).step_by(5000) {
            p.update(t,true,Some(0));
            p.observe_pressure(Some(0.9),Some(8.0),60,0);
            p.recover_discretionary(t,0);
        }
        assert_eq!(p.rank,0);
        assert_eq!(p.recovery_state(),(false,false));
        assert_eq!(p.recovery_confirmed,1);
    }
    #[test]
    fn gpu_pressure_requires_valid_windows_and_fair_preserves_sixty() {
        let mut p=ThermalWorkload::default();
        p.observe_pressure(None,Some(15.0),60,1);
        p.observe_pressure(None,None,60,1);
        for _ in 0..2 {p.observe_pressure(None,Some(15.0),60,1);}
        assert_eq!(p.rank,0);
        p.observe_pressure(None,Some(15.0),60,1);
        assert_eq!(p.rank,2);assert_eq!(p.cap(60),60);
        for _ in 0..3 {p.observe_pressure(None,Some(7.0),60,0);}
        assert!(p.pressure_active);
        p.observe_pressure(None,Some(7.0),60,0);
        assert!(!p.pressure_active);
        p.interrupt();assert_eq!(p.rank,2);assert!(!p.pressure_active);
    }
    #[test]
    fn menu_observation_gap_is_not_evidence_of_cooling() {
        let mut p=ThermalWorkload::default();
        for _ in 0..6 {p.observe_pressure(Some(1.4),Some(13.0),60,0);}
        assert_eq!(p.rank,2);
        for t in (0..=180_000).step_by(2000) {
            p.update(t,true,Some(0));
            // No foreground workload sample in an idle menu.
            p.restart_pressure_window();
        }
        assert!(p.pressure_active);
        assert_eq!(p.rank,2);
        assert_eq!(p.cap(60),60);
        assert!(!p.pace_graph(60,0));
        p.observe_pressure(Some(0.9),Some(8.0),60,0);
        assert!(p.pressure_active);
        p.observe_pressure(Some(0.9),Some(8.0),60,0);
        assert!(!p.pressure_active);
    }
    #[test]
    fn nonquiet_windows_interrupt_discretionary_recovery_before_debounce() {
        let mut p=ThermalWorkload::default();
        p.update(0,true,Some(1));
        for t in (2000..=118_000).step_by(2000) {p.update(t,true,Some(0));}
        p.observe_pressure(Some(1.15),Some(10.0),60,0);
        p.update(120_000,true,Some(0));
        p.update(122_000,true,Some(0));
        assert_eq!(p.rank,1);
        assert_eq!(p.cap(60),60);
    }
    #[test]
    fn nominal_without_fresh_workload_windows_cannot_restore_extras() {
        let mut p=ThermalWorkload::default();
        p.update(0,true,Some(3));
        p.update(2000,true,Some(0));
        assert_eq!(p.cap(60),60);
        for t in (4000..=244_000).step_by(2000) {p.update(t,true,Some(0));}
        assert_eq!(p.rank,4);
        p.observe_pressure(None,None,60,0);
        p.recover_discretionary(244_000,0);
        assert_eq!(p.rank,4);
        assert_eq!(p.cap(60),60);
    }
    #[test]
    fn prolonged_fair_never_caps_and_serious_recovery_keeps_workload_savings() {
        let mut p=ThermalWorkload::default();
        for t in (0..=600_000).step_by(2000) {
            p.update(t,true,Some(1));
            assert_eq!(p.cap(60),60);
            if t==0 {assert_eq!(p.rank,1);}
            if t==30_000 {assert_eq!(p.rank,2);}
            if t==46_000 {assert_eq!(p.rank,3);}
            if t==90_000 {assert_eq!(p.rank,4);}
        }
        assert_eq!(p.thermal_floor_escalations,4);
        p.update(602_000,true,Some(3));
        assert_eq!(p.cap(60),45);
        for t in (604_000..=662_000).step_by(2000) {p.update(t,true,Some(3));}
        assert_eq!(p.cap(60),30);
        p.update(664_000,true,Some(1));
        assert_eq!(p.cap(60),60);
        assert_eq!(p.rank,4);
        for t in (666_000..=1_000_000).step_by(2000) {
            p.observe_pressure(Some(1.4),Some(15.0),60,1);
            p.update(t,true,Some(1));
            assert_eq!(p.cap(60),60,"fair and pressure cannot reapply the cap");
        }
    }
    #[test]
    fn fair_recovery_does_not_depend_on_gpu_or_cpu_feedback() {
        let mut p=ThermalWorkload::default();
        p.update(0,true,Some(3));
        assert_eq!(p.cap(60),45);
        p.update(2000,true,Some(1));
        p.restart_pressure_window();
        p.observe_pressure(None,None,60,1);
        assert_eq!(p.cap(60),60);
        p.update(4000,true,Some(6));
        assert_eq!(p.cap(60),30);
        p.update(6000,true,Some(0));
        assert_eq!(p.cap(60),60);
        assert_eq!(p.cap(30),30);
        assert_eq!(p.rank,4);
    }
    #[test]
    fn sustained_pressure_can_use_rank_three_without_a_protective_cap() {
        for (status, windows) in [(0,12),(1,6)] {
            let mut p=ThermalWorkload::default();
            for _ in 0..windows {
                p.observe_pressure(Some(1.6),Some(14.0),60,status);
                assert_eq!(p.cap(60),60);
                assert_eq!(p.protection_ceiling,0);
            }
            assert_eq!(p.rank,3);
            p.update(1000,true,Some(3));
            assert_eq!(p.cap(60),45);
            p.update(2000,true,None);
            assert_eq!(p.cap(60),45);
            p.update(3000,true,Some(1));
            assert_eq!(p.cap(60),60);
            assert_eq!(p.rank,4);
            assert_eq!(p.protection_transitions,2);
        }
    }
    #[test]
    fn prolonged_pressure_can_reach_tier_four_without_os_protection() {
        for (status, windows) in [(0,24),(1,12)] {
            let mut p=ThermalWorkload::default();
            for _ in 0..windows {
                p.observe_pressure(Some(1.6),Some(14.0),60,status);
                assert_eq!(p.cap(60),60);
            }
            assert_eq!(p.rank,4);
            assert_eq!(p.protection_ceiling,0);
        }
    }
    #[test]
    fn fair_without_high_gpu_samples_escalates_and_recovers_only_on_quiet_nominal() {
        let mut p=ThermalWorkload::default();
        for t in (0..=90_000).step_by(2000) {
            p.update(t,true,Some(1));
            assert_eq!(p.cap(60),60);
        }
        assert_eq!(p.rank,4);
        for t in (92_000..=222_000).step_by(5000) {
            p.update(t,true,Some(0));
            p.observe_pressure(Some(0.9),Some(8.0),60,0);
            p.recover_discretionary(t,0);
        }
        assert_eq!(p.rank,3);
        assert!(p.recovery_state().0);
        p.update(224_000,true,Some(1));
        assert_eq!(p.rank,4);
        assert_eq!(p.cap(60),60);
    }
    #[test]
    fn sustainable_cap_applies_before_heat_and_preserves_lower_limits() {
        for (requested, expected) in [(0,60),(20,20),(30,30),(60,60),(90,60),(120,60),(144,60)] {
            assert_eq!(sustained_gameplay_cap(requested), expected);
        }
    }
    #[test]
    fn sustained_fair_progressively_reduces_work_and_preserves_sixty() {
        let mut p=Sustained::default();
        for t in (0..=30_000).step_by(1000) {
            p.update(t,16.67,true,false,Some(1),0,60);
            assert_eq!(p.ceiling(60),60);
            if t==5000 {assert_eq!(p.rank,2);assert_eq!(p.ceiling(120),60);}
            if t==15000 {assert_eq!(p.rank,3);}
        }
        assert_eq!(p.rank,4);
        p.update(31000,16.67,true,false,Some(3),0,60);
        assert_eq!(p.rank,4);
    }
    #[test]
    fn sustained_missed_budget_reduces_from_requested_rank_and_recovers_slowly() {
        let mut p=Sustained::default();
        for i in 0..=200 {
            p.update(i*25,25.0,true,true,Some(0),2,60);
        }
        assert_eq!(p.rank,3);
        for i in 1..=4000 {
            p.update(5000+i*16,16.0,true,true,Some(0),2,60);
        }
        assert_eq!(p.rank,3,"first full cool minute has not passed");
        for i in 4001..=4400 {
            p.update(5000+i*16,16.0,true,true,Some(0),2,60);
        }
        assert_eq!(p.rank,2);
        p.update(80000,16.0,false,true,Some(0),2,60);
        assert_eq!(p.rank,0);
    }
    #[test]
    fn sustained_does_not_mix_frame_cadence_across_cap_changes() {
        let mut p=Sustained::default();
        for i in 0..180 {p.update(i*25,25.0,true,true,Some(0),0,60);}
        assert!(p.fps.is_none());
        p.update(4500,1000.0/45.0,true,true,Some(0),0,45);
        assert!(p.fps.is_none());
        assert_eq!(p.rank,0);
        assert_eq!(p.window_frames,1);
        for i in 1..=230 {p.update(4500+i*22,1000.0/45.0,true,true,Some(0),0,45);}
        assert!(p.fps.is_some_and(|fps|(fps-45.0).abs()<0.01));
        assert_eq!(p.rank,0);
    }
    #[test]
    fn fixed_resolution_measures_cadence_without_adaptive_rank() {
        let mut p=Sustained::default();
        for n in 0..=300 {
            p.update(n*20,20.0,false,true,Some(1),1,60);
            assert_eq!(p.rank,0);
        }
        assert!(p.fps.is_some_and(|fps|(fps-50.0).abs()<0.01));
        p.update(6020,20.0,false,true,Some(3),1,45);
        assert!(p.fps.is_none());
        assert_eq!(p.rank,0);
        for n in 1..=250 {
            p.update(6020+n*25,25.0,false,true,Some(3),1,45);
        }
        // The transition itself contributed one 20 ms frame to the new
        // window, followed by 200 frames of 25 ms. Measure the actual
        // mixed cadence, then require a full uniform window at 40 FPS.
        let transition_fps=201.0_f32*1000.0/5020.0;
        assert!(p.fps.is_some_and(|fps|(fps-transition_fps).abs()<0.01));
        assert_eq!(p.rank,0);
        for n in 251..=400 {
            p.update(6020+n*25,25.0,false,true,Some(3),1,45);
        }
        assert!(p.fps.is_some_and(|fps|(fps-40.0).abs()<0.01));
        assert_eq!(p.rank,0);
        p.update(17000,25.0,false,false,Some(3),1,45);
        assert!(p.fps.is_none());
        p.update(17025,25.0,true,true,Some(3),1,45);
        assert_eq!(p.rank,4);
        assert!(p.fps.is_none());
    }
    #[test]
    fn sustained_excludes_menu_and_interruption_from_frame_feedback() {
        let mut p=Sustained::default();
        for i in 0..1000 {p.update(i*50,50.0,true,false,Some(0),0,60);}
        assert_eq!(p.rank,0);
        p.update(90000,10000.0,true,true,Some(0),0,60);
        assert_eq!(p.rank,0);
        assert!(p.fps.is_none());
        p.update(90001,16.0,true,true,Some(6),0,60);
        assert_eq!(p.rank,4);
    }
    #[test]
    fn ios_resolution_can_reduce_load_early_without_reducing_frame_cap() {
        let mut resolution = Policy::default();
        let mut fps = Policy::default();
        let fair = reading(ios_status(1),-1);
        for now in [0,2000,4000,6000] {
            resolution.update(now,true,fair.map(ios_resolution_sample));
            fps.update(now,true,fair);
        }
        assert_eq!(resolution.level,Level::Warm);
        assert_eq!(resolution.fsr_rank(0),2);
        assert_eq!(resolution.fsr_rank(4),4);
        assert_eq!(fps.ios_cap(60),60);
        for now in (8000..=80000).step_by(2000) {
            resolution.update(now,true,fair.map(ios_resolution_sample));
        }
        assert_eq!(resolution.level,Level::Warm);
        for now in (82000..=142000).step_by(2000) {
            resolution.update(now,true,reading(ios_status(0),-1).map(ios_resolution_sample));
        }
        assert_eq!(resolution.level,Level::Manual);
        resolution.update(144000,false,fair.map(ios_resolution_sample));
        assert_eq!(resolution.fsr_rank(0),0);
    }
    #[test]
    fn ios_fair_monitoring_serious_ceiling_and_cool_recovery() {
        let mut p=Policy::default();
        for now in [0, 5000, 10000, 20000] {
            p.update(now,true,reading(ios_status(1),-1));
            assert_eq!(p.ios_cap(60),60);
            assert_eq!(p.ios_cap(120),120);
        }
        p.update(20001,true,reading(ios_status(2),-1));
        assert_eq!(p.ios_cap(60),45);
        assert_eq!(p.ios_cap(30),30);
        assert_eq!(p.ios_cap(0),45);
        p.update(20002,true,reading(ios_status(1),-1));
        for now in [30002,40002,50002,60002,70002,80001] {
            p.update(now,true,reading(ios_status(1),-1));
            assert_eq!(p.ios_cap(60),45);
        }
        p.update(80002,true,reading(ios_status(1),-1));
        assert_eq!(p.ios_cap(60),60);
        assert_eq!(ios_status(3),6);
    }
    #[test]
    fn consent_and_feedback_loss_use_manual_settings() {
        let mut p = Policy::default();
        p.update(0, false, reading(6, 1200));
        assert_eq!(p.cap(60), 60);
        p.update(1, true, reading(3, -1));
        assert_eq!(p.cap(60), 30);
        for sample in [
            None,
            Some(Sample {
                active: false,
                ..reading(3, -1).unwrap()
            }),
            Some(Sample {
                age_ms: 25001,
                ..reading(3, -1).unwrap()
            }),
            reading(-1, -1),
        ] {
            p.update(2, true, reading(3, -1));
            p.update(3, true, sample);
            assert_eq!(p.level, Level::Manual);
            assert_eq!(p.cap(0), 0);
        }
    }
    #[test]
    fn warm_requires_continuous_five_seconds_and_hot_is_immediate() {
        let mut p = Policy::default();
        p.update(0, true, reading(2, -1));
        p.update(4999, true, reading(2, -1));
        assert_eq!(p.level, Level::Manual);
        p.update(5000, true, reading(1, -1));
        p.update(6000, true, reading(0, 850));
        p.update(10999, true, reading(0, 850));
        assert_eq!(p.level, Level::Manual);
        p.update(11000, true, reading(0, 850));
        assert_eq!(p.cap(60), 45);
        p.update(11001, true, reading(0, 1000));
        assert_eq!(p.cap(60), 30);
    }
    #[test]
    fn recovery_needs_continuous_cooling_and_one_step_per_minute() {
        let mut p = Policy::default();
        p.update(0, true, reading(3, 1100));
        p.update(1, true, reading(0, 600));
        for now in [10001, 20001, 30001, 40001, 50001, 60000] {
            p.update(now, true, reading(0, 600));
        }
        assert_eq!(p.level, Level::Hot);
        p.update(60001, true, reading(0, 700));
        p.update(70000, true, reading(1, 600));
        for now in [80000, 90000, 100000, 110000, 120000, 130000] {
            p.update(now, true, reading(1, 600));
        }
        assert_eq!(p.level, Level::Warm);
        p.update(130001, true, reading(0, 600));
        for now in [140001, 150001, 160001, 170001, 180001, 190000] {
            p.update(now, true, reading(0, 600));
        }
        assert_eq!(p.level, Level::Warm);
        p.update(190001, true, reading(0, 600));
        assert_eq!(p.level, Level::Manual);
    }
    #[test]
    fn manual_edits_are_always_the_baseline_not_an_old_snapshot() {
        let mut p = Policy::default();
        p.update(0, true, reading(3, -1));
        assert_eq!(p.cap(20), 20);
        assert_eq!(p.cap(120), 30);
        assert_eq!(p.fsr_rank(4), 4);
        assert_eq!(p.fsr_rank(1), 3);
        p.update(1, false, reading(3, -1));
        assert_eq!(p.cap(120), 120);
        assert_eq!(p.fsr_rank(1), 1);
    }
    #[test]
    fn sample_parser_rejects_unbounded_unknown_and_non_numeric_input() {
        assert_eq!(Sample::parse("1,3,900,10").unwrap().status, 3);
        for bad in [
            "",
            "2,0,0,0",
            "1,7,0,0",
            "1,0,NaN,0",
            "1,0,10001,0",
            "1,0,0,-1",
            "1,0,0,0,extra",
        ] {
            assert!(Sample::parse(bad).is_none(), "{bad}");
        }
    }
    #[test]
    fn missing_feedback_intervals_do_not_count_as_continuous_cooling() {
        let mut p = Policy::default();
        p.update(0, true, reading(3, -1));
        p.update(1, true, reading(0, 500));
        p.update(120001, true, reading(0, 500));
        assert_eq!(
            p.level,
            Level::Hot,
            "a long foreground stall is not a minute of observed cooling"
        );
        for now in [130001, 140001, 150001, 160001, 170001, 180001] {
            p.update(now, true, reading(0, 500));
        }
        assert_eq!(p.level, Level::Warm);
    }
}
