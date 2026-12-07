//! Same deterministic integer workload for serial, persistent and dispatch runs.
//! Synthetic arithmetic only; not a claim about actual Fallout geometry costs.
pub const MAX_JOBS:usize=64;
pub const MAX_ITERATIONS:u32=32768;
pub fn compute(seed:u64,iterations:u32,mut cancelled:impl FnMut()->bool)->Option<u64>{
    if iterations==0||iterations>MAX_ITERATIONS{return None;}
    let mut x=seed^0x9e3779b97f4a7c15;
    for block in 0..iterations.div_ceil(256){
        if cancelled(){return None;}
        let start=block*256;
        for i in start..(start+256).min(iterations){
            x=x.wrapping_add(u64::from(i)).rotate_left(17);
            x^=x>>13;
            x=x.wrapping_mul(0xbf58476d1ce4e5b9);
        }
    }
    Some(x)
}
pub fn fold(digest:u64,value:u64)->u64{digest.rotate_left(7)^value.wrapping_mul(0x94d049bb133111eb)}
#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn deterministic_and_seed_sensitive(){
        let a=compute(1,8192,||false).unwrap();
        assert_eq!(a,compute(1,8192,||false).unwrap());
        assert_ne!(a,compute(2,8192,||false).unwrap());
    }
    #[test] fn cancellation_checked_at_bounded_intervals(){
        let mut checks=0;
        assert_eq!(compute(1,32768,||{checks+=1;checks==3}),None);
        assert_eq!(checks,3);
        assert_eq!(compute(1,0,||false),None);
        assert_eq!(compute(1,32769,||false),None);
    }
}
