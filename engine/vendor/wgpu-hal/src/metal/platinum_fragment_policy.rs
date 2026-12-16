//! Decide once, before creating any Metal sampler or layout. An ICB lane
//! can suspend during play, but already created resources keep their ABI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum FragmentPath {
    Off = 1,
    Unsupported = 2,
    FailedProbe = 3,
    Direct = 4,
    Automatic = 5,
    Requested = 6,
}

impl FragmentPath {
    pub(super) fn tables(self) -> bool {
        matches!(self, Self::Automatic | Self::Requested)
    }
}

pub(super) fn choose(
    mode: &str,
    capable: bool,
    probe: impl FnOnce() -> (u8, [u8; 4]),
) -> FragmentPath {
    if !matches!(mode, "auto" | "1") {
        return FragmentPath::Off;
    }
    if !capable {
        return FragmentPath::Unsupported;
    }
    let (device, [opaque, mask, table, table_mask]) = probe();
    if device != 1 || table != 1 || table_mask != 1 {
        return FragmentPath::FailedProbe;
    }
    if mode == "1" {
        FragmentPath::Requested
    } else if matches!(opaque, 4 | 5) && matches!(mask, 4 | 5) {
        // Both ordinary direct pipelines compiled, both rejected ICBs.
        FragmentPath::Automatic
    } else {
        FragmentPath::Direct
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opt_out_and_unsupported_hardware_never_run_the_probe() {
        for mode in ["0", "", "invalid"] {
            assert_eq!(choose(mode, true, || unreachable!()), FragmentPath::Off);
        }
        for mode in ["1", "auto"] {
            assert_eq!(choose(mode, false, || unreachable!()), FragmentPath::Unsupported);
        }
    }

    #[test]
    fn require_both_argument_variants_and_a_working_device() {
        for mode in ["auto", "1"] {
            for failure in [0, 2, 3, 4, 5, 6] {
                for results in [(failure, [5,5,1,1]), (1,[5,5,failure,1]), (1,[5,5,1,failure])] {
                    assert!(!choose(mode, true, || results).tables());
                }
            }
        }
    }

    #[test]
    fn auto_matches_the_measured_rejection_without_forcing_supported_devices() {
        assert_eq!(choose("auto", true, || (1, [5,5,1,1])), FragmentPath::Automatic);
        assert_eq!(choose("1", true, || (1, [1;4])), FragmentPath::Requested);
        for result in [0, 1, 3, 6] {
            assert!(!choose("auto", true, || (1, [result,5,1,1])).tables());
            assert!(!choose("auto", true, || (1, [4,result,1,1])).tables());
        }
    }
}
