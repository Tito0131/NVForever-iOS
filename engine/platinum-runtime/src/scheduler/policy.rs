//! Provisional measured-policy interface. No automatic thermal bypass or
//! actual gameplay timing decisions. Costs are estimates supplied by owner.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Thermal {Nominal,Fair,Serious,Critical}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Choice {Defer,Direct,Pool{workers:usize,chunk:usize},Dispatch{chunks:usize}}
#[derive(Clone,Copy,Debug)]
pub struct Request{
    pub jobs:usize,pub estimated_serial_ns:u64,pub deadline_ns:u64,
    pub frame_critical:bool,pub thermal:Thermal,pub spare_workers:usize,
}
/// Conservative candidate policy, not calibrated production thresholds.
/// Direct requires a bounded pure kernel and a caller-provided time budget.
/// Defer means keep ownership/backpressure, never silently drop work.
pub fn choose(r:Request)->Choice{
    if r.jobs==0||r.deadline_ns==0||r.estimated_serial_ns==0||r.thermal==Thermal::Critical{return Choice::Defer;}
    if !r.frame_critical&&r.thermal==Thermal::Serious{return Choice::Defer;}
    if r.estimated_serial_ns<=50_000&&r.estimated_serial_ns<=r.deadline_ns{return Choice::Direct;}
    let cap=r.spare_workers.min(if r.thermal==Thermal::Nominal{4}else{2}).min(r.jobs);
    if cap==0{return Choice::Defer;}
    let balanced=cap.min(2);
    let workers=if r.frame_critical&&r.estimated_serial_ns.div_ceil(balanced as u64)>r.deadline_ns{cap}else{balanced};
    // No dispatch choice until asynchronous adapter obeys the same ownership
    // and cancellation contracts. Keep the enum for matched native testing.
    Choice::Pool{workers,chunk:if r.frame_critical&&r.jobs>=32{4}else{1}}
}
#[cfg(test)]
mod tests{
    use super::*;
    fn request()->Request{Request{jobs:64,estimated_serial_ns:3_500_000,deadline_ns:2_000_000,frame_critical:true,thermal:Thermal::Nominal,spare_workers:4}}
    #[test] fn balanced_and_pressure(){let mut r=request();assert_eq!(choose(r),Choice::Pool{workers:2,chunk:4});r.deadline_ns=1_000_000;assert_eq!(choose(r),Choice::Pool{workers:4,chunk:4});r.thermal=Thermal::Fair;assert_eq!(choose(r),Choice::Pool{workers:2,chunk:4});}
    #[test] fn direct_and_thermal_guard(){let mut r=request();r.estimated_serial_ns=20_000;r.jobs=1;assert_eq!(choose(r),Choice::Direct);r.thermal=Thermal::Critical;assert_eq!(choose(r),Choice::Defer);r.thermal=Thermal::Serious;r.frame_critical=false;assert_eq!(choose(r),Choice::Defer);}
    #[test] fn budget_and_unknown_cost(){let mut r=request();r.spare_workers=0;assert_eq!(choose(r),Choice::Defer);r.estimated_serial_ns=0;assert_eq!(choose(r),Choice::Defer);r.jobs=0;assert_eq!(choose(r),Choice::Defer);}
}
