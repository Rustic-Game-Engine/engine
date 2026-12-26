//! Physical pixel sizing shared by desktop, embedded and browser game views.

/// Maximum edge of an 8K UHD frame, in either orientation.
pub const MAX_GAME_DIMENSION: u32 = 7680;
/// Bound allocations even for square and near-square windows.
pub const MAX_GAME_PIXELS: u32 = MAX_GAME_DIMENSION * 4320;

/// Game views follow the available physical pixels by default.
pub fn game_view_extent(extent: [u32; 2]) -> [u32; 2] {
    window_view_extent(extent)
}

/// Preserve the window aspect, including portrait and ultrawide layouts.
pub fn window_view_extent(extent: [u32; 2]) -> [u32; 2] {
    if extent.contains(&0) {
        return [1, 1];
    }
    bounded_extent(extent.map(f64::from))
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn bounded_extent([width, height]: [f64; 2]) -> [u32; 2] {
    let edge_scale = f64::from(MAX_GAME_DIMENSION) / width.max(height);
    let area_scale = (f64::from(MAX_GAME_PIXELS) / (width * height)).sqrt();
    let scale = 1.0_f64.min(edge_scale).min(area_scale);
    [width, height].map(|value| (value * scale).max(1.0) as u32)
}

/// Only an explicit game window setting should letterbox the scene.
#[cfg(feature = "native")]
pub(crate) fn aspect_view_extent(extent: [u32; 2], aspect: f64) -> [u32; 2] {
    let [width, height] = extent.map(f64::from);
    bounded_extent([width.min(height * aspect), height.min(width / aspect)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_pixels_follow_the_view_within_the_8k_budget() {
        for size in [[2560, 1080], [1080, 1920], [7680, 4320], [4320, 7680]] {
            assert_eq!(game_view_extent(size), size);
        }
        assert_eq!(window_view_extent([15360, 8640]), [7680, 4320]);
        assert_eq!(window_view_extent([8192, 2048]), [7680, 1920]);
        assert_eq!(window_view_extent([u32::MAX; 2]), [5760; 2]);
        assert_eq!(window_view_extent([0, 720]), [1, 1]);
    }

    #[cfg(feature = "native")]
    #[test]
    fn explicit_aspect_fits_before_scaling() {
        assert_eq!(aspect_view_extent([7680, 4320], 4.0 / 3.0), [5760, 4320]);
        assert_eq!(aspect_view_extent([900, 1600], 16.0 / 9.0), [900, 506]);
    }
}
