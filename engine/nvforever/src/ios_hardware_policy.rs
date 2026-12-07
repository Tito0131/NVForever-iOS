pub(super) fn select_a19_profile(model:&str, cores:Option<usize>, baseline:bool)->bool {
    !baseline && cores.is_some_and(|n|n>=6) && matches!(model,"iPhone18,1"|"iPhone18,2"|"iPhone18,3"|"iPhone18,4"|"iPhone18,5")
}

#[cfg(test)]
mod hardware_tests {
    use super::select_a19_profile;
    #[test] fn known_models_and_fallback() {
        for model in ["iPhone18,1","iPhone18,2","iPhone18,3","iPhone18,4","iPhone18,5"] { assert!(select_a19_profile(model,Some(6),false)); }
        for model in ["iPhone17,2","iPhone19,2","arm64",""] { assert!(!select_a19_profile(model,Some(6),false)); }
        assert!(!select_a19_profile("iPhone18,2",Some(4),false));
        assert!(!select_a19_profile("iPhone18,2",None,false));
        assert!(!select_a19_profile("iPhone18,2",Some(6),true));
    }
}
