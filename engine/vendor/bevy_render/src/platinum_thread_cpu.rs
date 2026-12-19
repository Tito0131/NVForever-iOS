//! Low-frequency CPU clock samples taken on the *actual* long-lived thread.
//! These are independent windows, not render schedule wall time or GPU time.
use std::{sync::Mutex, time::Instant};

#[derive(Clone, Copy, Debug)]
pub struct ThreadCpuSample {
    pub cpu_seconds: f64,
    pub wall_seconds: f64,
    pub iterations: u64,
    pub sampled_at: Instant,
}

pub struct ThreadCpuSamples(Mutex<Option<ThreadCpuSample>>);

impl ThreadCpuSamples {
    pub const fn new() -> Self { Self(Mutex::new(None)) }
    pub fn clear(&self) { if let Ok(mut sample) = self.0.lock() { *sample = None; } }
    pub fn latest(&self) -> Option<ThreadCpuSample> { self.0.try_lock().ok().and_then(|s| *s) }
}

/// Owned by exactly one thread for its lifetime, never stored in an ECS
/// resource whose systems may execute on different threads.
pub struct ThreadCpuMeter {
    previous: Option<(Instant, f64)>,
    iterations: u64,
    // Prevent moving a live clock between threads.
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

fn clock() -> Option<f64> {
    let mut t: libc::timespec = unsafe { std::mem::zeroed() };
    (unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) } == 0
        && t.tv_sec >= 0 && (0..1_000_000_000).contains(&t.tv_nsec))
        .then(|| t.tv_sec as f64 + t.tv_nsec as f64 / 1e9)
}

impl ThreadCpuMeter {
    pub fn new(samples: &ThreadCpuSamples) -> Self {
        samples.clear();
        Self { previous: clock().map(|cpu| (Instant::now(), cpu)), iterations: 0,
            _thread: std::marker::PhantomData }
    }

    pub fn completed(&mut self, samples: &ThreadCpuSamples) {
        self.iterations += 1;
        // No syscalls, allocations or locks in the common path. At most 1
        // CPU-clock read per second during normal gameplay.
        if self.iterations % 32 != 0 { return; }
        let now = Instant::now();
        if self.previous.is_some_and(|(at, _)| now.duration_since(at).as_secs_f64() < 1.0) { return; }
        let next = clock().map(|cpu| (now, cpu));
        if let (Some((at, before)), Some((_, after))) = (self.previous, next) {
            let wall_seconds = now.duration_since(at).as_secs_f64();
            let cpu_seconds = after - before;
            if cpu_seconds >= 0.0 && cpu_seconds <= wall_seconds + 0.002 {
                let sample = ThreadCpuSample { cpu_seconds, wall_seconds,
                    iterations: self.iterations, sampled_at: now };
                if let Ok(mut latest) = samples.0.try_lock() { *latest = Some(sample); }
            } else { samples.clear(); }
        } else { samples.clear(); }
        self.previous = next;
        self.iterations = 0;
    }
}
