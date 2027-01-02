// Fixed ASCII action labels use the same 15px font. Reserve enough space
// before flex layout: min-content measurement otherwise shrinks wrapped
// labels to a single glyph, making the whole menu grow vertically.
pub(super) const ACTION_FONT_SIZE: f32 = 15.0;
pub(super) const ACTION_PAD_X: f32 = 10.0;
pub(super) fn action_width(label: &str) -> f32 {
    (label.chars().count() as f32 * ACTION_FONT_SIZE * 0.75 + ACTION_PAD_X * 2.0).max(44.0)
}

pub(super) fn rows_for_viewport(width: f32, height: f32) -> usize {
    let rows: usize = match height {
        h if h >= 700.0 => 7,
        h if h >= 500.0 => 4,
        h if h >= 400.0 => 3,
        _ => 2,
    };
    // Narrow scenes can wrap entire actions to an extra row. Reserve that
    // height for the header and controls rather than overflowing the pager.
    if width * 0.86 < 560.0 && height < 500.0 {
        rows.saturating_sub(1).max(1)
    } else { rows }
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    #[test]
    fn folded_unfolded_and_compact_pagination() {
        assert_eq!(rows_for_viewport(956.0, 440.0), 3);
        assert_eq!(rows_for_viewport(890.0, 626.0), 4);
        assert_eq!(rows_for_viewport(480.0, 360.0), 1);
        assert_eq!(rows_for_viewport(852.0, 393.0), 2);
        assert_eq!(rows_for_viewport(1000.0, 750.0), 7);
    }
    #[test]
    fn actions_reserve_a_single_line_and_touch_target() {
        for label in ["Folders", "All folders", "Load order", "Import", "Back",
            "Enable all", "Disable all", "Disable every mod", "Open", "Remove",
            "Refresh", "Previous", "Next", "Earlier", "Later", "Enable", "Disable"] {
            let width = action_width(label);
            assert!(width >= 44.0);
            assert!(width - 2.0 * ACTION_PAD_X >= label.chars().count() as f32 * ACTION_FONT_SIZE * 0.75);
        }
        let header = ["All folders", "Load order", "Import", "Back"].iter()
            .map(|label| action_width(label)).sum::<f32>() + 96.0 + 4.0 * 7.0;
        assert!(header < 560.0);
    }
}
