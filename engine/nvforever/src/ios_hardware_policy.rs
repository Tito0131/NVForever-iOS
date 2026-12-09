// One startup policy for Bevy and Rayon. These are worker counts, not
// core affinities; iOS schedules the threads. Keep the two read workers
// independent so loading cannot starve shader compilation.
pub(crate) const A19_IO:usize=1;
pub(crate) const A19_ASYNC:usize=2;
pub(crate) const A19_COMPUTE:usize=3;
pub(crate) const A19_RAYON:usize=3;
pub(crate) const A19_BEVY_TOTAL:usize=A19_IO+A19_ASYNC+A19_COMPUTE;

pub(super) fn select_a19_profile(model:&str, cores:Option<usize>, baseline:bool)->bool {
    !baseline && cores.is_some_and(|n|n>=6) && matches!(model,"iPhone18,1"|"iPhone18,2"|"iPhone18,3"|"iPhone18,4"|"iPhone18,5")
}

#[cfg(test)]
mod hardware_tests {
    use super::select_a19_profile;
    #[test] fn worker_budget() {
        assert_eq!(super::A19_BEVY_TOTAL,6);
        assert_eq!(super::A19_RAYON,super::A19_COMPUTE);
    }
    #[test] fn known_models_and_fallback() {
        for model in ["iPhone18,1","iPhone18,2","iPhone18,3","iPhone18,4","iPhone18,5"] { assert!(select_a19_profile(model,Some(6),false)); }
        for model in ["iPhone17,2","iPhone19,2","arm64",""] { assert!(!select_a19_profile(model,Some(6),false)); }
        assert!(!select_a19_profile("iPhone18,2",Some(4),false));
        assert!(!select_a19_profile("iPhone18,2",None,false));
        assert!(!select_a19_profile("iPhone18,2",Some(6),true));
    }
}
