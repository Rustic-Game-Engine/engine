//! Physical pixel sizing shared by embedded and native game views.

/// Upper bound for either dimension of a transported game frame.
pub const MAX_GAME_DIMENSION: u32 = 4096;

/// Fits the fixed 16:9 game view inside physical pixels, bounded for transport.
/// Zero-sized/minimized views retain a minimal valid render target.
pub fn game_view_extent([width, height]: [u32; 2]) -> [u32; 2] {
    let width = u64::from(width.max(1));
    let height = u64::from(height.max(1));
    let (width, height) = if width * 9 > height * 16 {
        (height * 16 / 9, height)
    } else {
        (width, (width * 9 / 16).max(1))
    };
    bounded_extent([width, height])
}

/// Fits the whole window while preserving its aspect ratio within transport limits.
pub fn window_view_extent(extent: [u32; 2]) -> [u32; 2] {
    if extent.contains(&0) {
        return [1, 1];
    }
    bounded_extent(extent.map(u64::from))
}

fn bounded_extent([width, height]: [u64; 2]) -> [u32; 2] {
    let largest = width.max(height);
    let divisor = largest.max(u64::from(MAX_GAME_DIMENSION));
    [width, height].map(|value| {
        u32::try_from((value * u64::from(MAX_GAME_DIMENSION) / divisor).max(1))
            .unwrap_or(MAX_GAME_DIMENSION)
    })
}

/// Fits a configurable game image inside its window, retaining the transport limit.
#[cfg(feature = "native")]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn aspect_view_extent(extent: [u32; 2], aspect: f64) -> [u32; 2] {
    if aspect.to_bits() == (16.0_f64 / 9.0).to_bits() {
        return game_view_extent(extent);
    }
    let [width, height] = extent.map(|dimension| f64::from(dimension.max(1)));
    let width = width.min(height * aspect);
    let height = height.min(width / aspect);
    let scale = (f64::from(MAX_GAME_DIMENSION) / width.max(height)).min(1.0);
    [width, height].map(|dimension| (dimension * scale).max(1.0) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_view_tracks_physical_size_and_letterboxing() {
        assert_eq!(game_view_extent([1920, 1080]), [1920, 1080]);
        assert_eq!(game_view_extent([1080, 1920]), [1080, 607]);
        assert_eq!(game_view_extent([2560, 1080]), [1920, 1080]);
        assert_eq!(game_view_extent([3840, 2160]), [3840, 2160]);
        assert_eq!(game_view_extent([7680, 4320]), [4096, 2304]);
        assert_eq!(game_view_extent([0, 0]), [1, 1]);
        assert_eq!(game_view_extent([u32::MAX, u32::MAX]), [4096, 2303]);
    }

    #[test]
    fn window_view_keeps_wide_and_tall_aspect_ratios() {
        assert_eq!(window_view_extent([2560, 1080]), [2560, 1080]);
        assert_eq!(window_view_extent([1080, 1920]), [1080, 1920]);
        assert_eq!(window_view_extent([8192, 2048]), [4096, 1024]);
        assert_eq!(window_view_extent([0, 0]), [1, 1]);
    }
}
