//! Mobile inertial scrolling, shared by menu owners. No UI, device, or game state.
//! A fling never owns input: the menu cancels it on a new contact or changed context.
use std::time::Instant;

#[derive(Clone,Copy,Debug,Default)]
pub(crate) struct Motion {
    velocity:f32,
    last:Option<Instant>,
}
impl Motion {
    pub fn sample(&mut self,delta:f32) {
        let now=Instant::now();
        let dt=self.last.map_or(1.0/60.0,|t|now.saturating_duration_since(t).as_secs_f32());
        self.last=Some(now);
        self.sample_dt(delta,dt);
    }
    fn sample_dt(&mut self,delta:f32,dt:f32) {
        if !delta.is_finite() || !dt.is_finite() {self.velocity=0.0;return;}
        let measured=(delta/dt.clamp(1.0/120.0,0.12)).clamp(-3000.0,3000.0);
        self.velocity=if self.velocity*measured<0.0 {measured} else {self.velocity*0.25+measured*0.75};
    }
    pub fn release(self)->Fling {
        let velocity=if self.last.is_some_and(|t|t.elapsed().as_secs_f32()<0.10){self.velocity}else{0.0};
        Fling{velocity,last:Instant::now()}
    }
}
#[derive(Clone,Copy,Debug)]
pub(crate) struct Fling {velocity:f32,last:Instant}
impl Fling {
    pub fn tick(&mut self)->f32 {
        let now=Instant::now();
        let dt=now.saturating_duration_since(self.last).as_secs_f32();
        self.last=now;
        self.step(dt)
    }
    fn step(&mut self,dt:f32)->f32 {
        // A background/resume gap must never teleport a list.
        if !dt.is_finite() || !(0.0..=0.15).contains(&dt) {self.velocity=0.0;return 0.0;}
        let decay=(-7.0*dt).exp();
        let delta=self.velocity*(1.0-decay)/7.0;
        self.velocity*=decay;
        if self.velocity.abs()<12.0 {self.velocity=0.0;}
        delta
    }
    pub fn active(&self)->bool {self.velocity.abs()>=12.0}
}
#[cfg(test)]
mod tests {
    use super::*;
    fn fling(v:f32)->Fling {Fling{velocity:v,last:Instant::now()}}
    #[test] fn integration_is_frame_rate_independent() {
        let mut a=fling(800.0);let mut b=a;
        let x:f32=(0..30).map(|_|a.step(1.0/60.0)).sum();
        let y:f32=(0..60).map(|_|b.step(1.0/120.0)).sum();
        assert!((x-y).abs()<0.01);
    }
    #[test] fn suspended_and_invalid_frames_stop() {
        let mut a=fling(800.0);assert_eq!(a.step(1.0),0.0);assert!(!a.active());
        let mut b=fling(-800.0);assert_eq!(b.step(f32::NAN),0.0);assert!(!b.active());
    }
    #[test] fn velocity_is_bounded_and_reverses() {
        let mut m=Motion::default();m.sample_dt(99999.0,0.001);assert!(m.velocity<=3000.0);
        m.sample_dt(-20.0,0.02);assert!(m.velocity<0.0);
    }
}
