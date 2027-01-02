//! Output pixel budget for resizable iOS views. Only the reduced-output
//! presets participate; the explicitly selected Native preset stays native.
// Allow a full inner-display-sized scene at the user's requested scale.
// Cap only larger, unexpected scene sizes rather than treating the inner panel as a phone.
const DUO_POINT_AREA_BUDGET: f64 = 650_000.0;

pub(super) fn bounded_scale(requested: f64, width: f64, height: f64) -> f64 {
    let area = width * height;
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 || !area.is_finite() {
        return requested;
    }
    if area <= DUO_POINT_AREA_BUDGET { return requested; }
    // Quantize downward to avoid churn from subpoint changes in the scene.
    let scale = (requested * (DUO_POINT_AREA_BUDGET / area).sqrt() * 64.0).floor() / 64.0;
    scale.max(0.5).min(requested)
}

/// UIKit's fixed screen space is measured in portrait-up coordinates, even
/// when the device's inner display is wider than it is tall in that position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WideAxis { PortraitUp, Landscape }

pub(super) fn wide_axis(width: f64, height: f64) -> Option<WideAxis> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 || width == height {
        return None;
    }
    Some(if width > height { WideAxis::PortraitUp } else { WideAxis::Landscape })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn longest_axis_follows_fixed_display_not_device_label() {
        assert_eq!(wide_axis(393.0, 852.0), Some(WideAxis::Landscape));
        assert_eq!(wide_axis(890.0, 626.0), Some(WideAxis::PortraitUp));
        assert_eq!(wide_axis(626.0, 890.0), Some(WideAxis::Landscape));
        assert_eq!(wide_axis(0.0, 890.0), None);
        assert_eq!(wide_axis(f64::NAN, 890.0), None);
        assert_eq!(wide_axis(800.0, 800.0), None);
    }
    #[test]
    fn normal_phones_and_folded_view_keep_requested_scale() {
        for scale in [1.5, 2.0] {
            for (w,h) in [(852.0,393.0), (956.0,440.0), (678.0,466.0)] {
                assert_eq!(bounded_scale(scale,w,h),scale);
            }
        }
    }
    #[test]
    fn unfolded_budget_preserves_aspect_and_recovers_after_fold() {
        for scale in [1.5, 2.0] {
            assert_eq!(bounded_scale(scale,890.0,626.0),scale);
            assert_eq!(bounded_scale(scale,626.0,890.0),scale);
            let inner = bounded_scale(scale,1100.0,800.0);
            assert!(inner < scale);
            assert!(1100.0 * 800.0 * inner * inner <= DUO_POINT_AREA_BUDGET * scale * scale);
            assert_eq!(inner,bounded_scale(scale,800.0,1100.0));
            assert_eq!(bounded_scale(scale,678.0,466.0),scale);
        }
    }
    #[test]
    fn empty_transient_geometry_does_not_override_user_setting() {
        assert_eq!(bounded_scale(1.5,0.0,626.0),1.5);
        assert_eq!(bounded_scale(2.0,f64::NAN,626.0),2.0);
    }
}
