// One startup policy for Bevy and Rayon. These are worker counts, not
// core affinities; iOS schedules the threads. Keep the two read workers
// independent so loading cannot starve shader compilation.
pub(crate) const A19_IO:usize=1;
pub(crate) const A19_ASYNC:usize=2;
pub(crate) const A19_COMPUTE:usize=3;
pub(crate) const A19_RAYON:usize=3;
pub(crate) const A19_BEVY_TOTAL:usize=A19_IO+A19_ASYNC+A19_COMPUTE;

// A single-variable profiling control. Keep the proven default until device
// measurements establish a better budget. Invalid values do not change it.
pub(super) fn compute_workers(requested: Option<usize>) -> usize {
    requested.filter(|&n| (1..=A19_COMPUTE).contains(&n)).unwrap_or(A19_COMPUTE)
}


// Display policy is deliberately separate from CPU/GPU performance tuning.
// Unknown devices fail closed to the legacy conventional-iPhone controls.
pub(super) fn select_duo_display(model:&str)->bool { model=="iPhone19,4" }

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
    #[test] fn compute_budget_is_bounded_and_defaults_unchanged() {
        for n in [1,2,3] { assert_eq!(super::compute_workers(Some(n)),n); }
        for n in [None,Some(0),Some(4),Some(usize::MAX)] {
            assert_eq!(super::compute_workers(n),super::A19_COMPUTE);
        }
    }
    #[test] fn duo_display_only_matches_the_foldable_hardware() {
        assert!(super::select_duo_display("iPhone19,4"));
        for model in ["iPhone19,2","iPhone19,3","iPhone19,7","iPhone18,1","iPhone18,2","iPhone18,3","iPhone18,4","iPhone18,5","iPhone17,2","arm64","unknown",""] {
            assert!(!super::select_duo_display(model));
        }
    }
    #[test] fn known_models_and_fallback() {
        for model in ["iPhone18,1","iPhone18,2","iPhone18,3","iPhone18,4","iPhone18,5"] { assert!(select_a19_profile(model,Some(6),false)); }
        for model in ["iPhone17,2","iPhone19,2","arm64",""] { assert!(!select_a19_profile(model,Some(6),false)); }
        assert!(!select_a19_profile("iPhone18,2",Some(4),false));
        assert!(!select_a19_profile("iPhone18,2",None,false));
        assert!(!select_a19_profile("iPhone18,2",Some(6),true));
    }
}
