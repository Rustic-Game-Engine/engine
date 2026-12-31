//! Tileable linear-light albedo and roughness maps generated once per cached surface.
use engine_world::{SurfaceTextures, TextureMap, TexturePreset};
use image::{Rgba, Rgba32FImage};
use std::f32::consts::TAU;

pub(super) fn factors(preset: TexturePreset) -> (f32, f32) {
    use TexturePreset as P;
    match preset {
        P::Metal => (0.32, 0.95),
        P::Gold | P::Copper => (0.22, 1.0),
        P::Rust => (0.82, 0.35),
        P::Marble | P::Tile => (0.20, 0.0),
        P::Plastic | P::Checkerboard => (0.5, 0.0),
        P::Leather | P::Wood | P::Granite => (0.62, 0.0),
        _ => (0.92, 0.0),
    }
}

const SIZE: u32 = 128;

#[allow(
    clippy::cast_precision_loss,
    reason = "texture coordinates are bounded by SIZE"
)]
fn coordinate(value: u32) -> f32 {
    value as f32
}

// A repeatable lattice with wrapped neighbors keeps the coarse patches seamless.
fn noise(x: u32, y: u32, step: u32) -> f32 {
    let cell = |i: u32, j: u32| {
        let index = i % (SIZE / step) + SIZE * (j % (SIZE / step));
        let hash = index.wrapping_mul(0x9e37_79b9);
        let mixed = (hash ^ (hash >> 16)).wrapping_mul(0x85eb_ca6b);
        f32::from((mixed >> 24) as u8) / 255.0
    };
    let (i, j) = (x / step, y / step);
    let fraction = |n: u32| coordinate(n % step) / coordinate(step);
    let row = |k| cell(i, k) + (cell(i + 1, k) - cell(i, k)) * fraction(x);
    row(j) + (row(j + 1) - row(j)) * fraction(y)
}

/// Resolve each slot independently so file maps and authored values win.
pub(super) fn generated(
    material: &SurfaceTextures,
) -> (Option<Rgba32FImage>, Option<Rgba32FImage>) {
    let terrain = material.terrain_layer != 0;
    let pattern = !material.maps.contains_key(&TextureMap::BaseColor)
        && (!terrain || material.preset != TexturePreset::Plastic);
    let finish = !terrain
        && material.roughness.is_none()
        && material.orm_map.is_none()
        && !material.maps.contains_key(&TextureMap::Roughness);
    if !pattern && !finish {
        return (None, None);
    }
    let (albedo, roughness) = maps(material.preset, terrain);
    (pattern.then_some(albedo), finish.then_some(roughness))
}

fn maps(preset: TexturePreset, terrain: bool) -> (Rgba32FImage, Rgba32FImage) {
    use TexturePreset as P;
    let (finish, _) = factors(preset);
    let mut roughness = Rgba32FImage::new(SIZE, SIZE);
    let albedo = Rgba32FImage::from_fn(SIZE, SIZE, |x, y| {
        let grain = noise(x, y, 1);
        let patch = noise(x, y, 16);
        let fleck = noise(x, y, 4);
        let stripe = |cycles: f32| (cycles * TAU).sin().abs();
        let u = coordinate(x) / coordinate(SIZE);
        let v = coordinate(y) / coordinate(SIZE);
        let mortar = y % 16 < 2 || (x + 16 * (y / 16)) % 32 < 2;
        let grout = x % 32 < 2 || y % 32 < 2;
        let bare_metal = patch + fleck * 0.5 < 0.55;
        let (color, light) = match preset {
            P::Plastic => ([1.0; 3], 0.96 + 0.04 * grain),
            P::Wood => (
                [0.53, 0.24, 0.085],
                0.44 + 0.44 * stripe(v * 9.0 + patch * 0.6) + grain * 0.12,
            ),
            P::Brick if mortar => ([0.5, 0.46, 0.4], 0.9),
            P::Brick => ([0.56, 0.12, 0.055], 0.56 + grain * 0.24 + patch * 0.2),
            P::Concrete => ([0.48; 3], 0.58 + patch * 0.22 + grain * 0.2),
            P::Marble => (
                [0.95, 0.94, 0.9],
                0.95 - 0.63 * stripe(u + v + patch * 0.5 + fleck * 0.06).powi(14),
            ),
            P::Granite => ([0.56, 0.52, 0.49], 0.12 + fleck * grain * 1.5),
            P::Slate => (
                [0.15, 0.19, 0.23],
                0.48 + 0.32 * patch + 0.2 * stripe(v * 5.0 + patch),
            ),
            P::Sand => (
                [0.86, 0.66, 0.35],
                0.65 + 0.23 * grain + 0.12 * stripe(3.0 * v + patch * 0.4),
            ),
            P::Grass => (
                [0.17, 0.48, 0.06],
                0.25 + 0.4 * patch + 0.35 * noise(x, y / 4, 1),
            ),
            P::Snow => ([0.87, 0.94, 1.0], 0.82 + 0.12 * patch + 0.06 * grain),
            P::Asphalt => ([0.16; 3], 0.28 + 0.72 * grain.powi(3)),
            P::Metal => (
                [0.67, 0.71, 0.75],
                0.68 + 0.24 * noise(0, y, 1) + 0.08 * grain,
            ),
            P::Gold => ([1.0, 0.72, 0.21], 0.9 + 0.1 * grain),
            P::Copper => ([0.97, 0.51, 0.29], 0.8 + 0.2 * noise(x, 0, 1)),
            P::Rust if bare_metal => ([0.23; 3], 0.6 + 0.4 * grain),
            P::Rust => ([0.54, 0.14, 0.036], 0.2 + 0.5 * fleck + 0.3 * grain),
            P::Rubber => ([0.052; 3], 0.74 + 0.26 * grain),
            P::Leather => ([0.24, 0.085, 0.035], 0.4 + 0.48 * fleck + 0.12 * grain),
            P::Fabric => (
                [0.49, 0.57, 0.68],
                0.39 + 0.4 * stripe(16.0 * (u + v)) + 0.21 * stripe(16.0 * (u - v)),
            ),
            P::Tile if grout => ([0.2; 3], 1.0),
            P::Tile => ([0.53, 0.8, 0.82], 0.92 + 0.08 * patch),
            P::Checkerboard => (
                [1.0; 3],
                if (x / 16 + y / 16).is_multiple_of(2) {
                    0.92
                } else {
                    0.035
                },
            ),
        };
        // Keep the authored palette for terrain. Objects get a neutral
        // pattern so even saturated instance colors retain the grain.
        let detail = match preset {
            P::Brick if mortar => 0.32,
            P::Tile if grout => 0.22,
            P::Granite => 0.25 + 0.45 * light,
            _ => light,
        };
        // Recesses scatter more light than the polished high spots.
        let rough = match preset {
            P::Tile if grout => 0.88,
            P::Rust if bare_metal => 0.35 + grain * 0.15,
            _ => finish + 0.32 * (0.75 - detail) + 0.08 * (grain - 0.5),
        }
        .clamp(0.04, 1.0);
        roughness.put_pixel(x, y, Rgba([rough, rough, rough, 1.0]));
        let [red, green, blue] = if terrain {
            color.map(|channel| channel * light)
        } else {
            [detail; 3]
        };
        Rgba([red, green, blue, 1.0])
    });
    (albedo, roughness)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_inputs_override_only_their_own_slot() {
        let mut material = SurfaceTextures::default();
        material
            .maps
            .insert(TextureMap::BaseColor, "paint.png".into());
        assert!(matches!(generated(&material), (None, Some(_))));
        material.maps.clear();
        material.orm_map = Some("packed.png".into());
        assert!(matches!(generated(&material), (Some(_), None)));
        material.orm_map = None;
        material.roughness = Some(0.3);
        assert!(matches!(generated(&material), (Some(_), None)));
        material.roughness = None;
        material
            .maps
            .insert(TextureMap::Roughness, "rough.png".into());
        assert!(matches!(generated(&material), (Some(_), None)));
    }

    #[test]
    fn all_twenty_presets_have_distinct_neutral_patterns_and_finishes() {
        let mut patterns = Vec::new();
        let mut finishes = Vec::new();
        for preset in TexturePreset::ALL {
            let (Some(pattern), Some(finish)) = generated(&SurfaceTextures {
                preset,
                ..Default::default()
            }) else {
                panic!("missing generated map for {preset:?}")
            };
            for map in [&pattern, &finish] {
                assert!(
                    map.pixels().any(|pixel| pixel != map.get_pixel(0, 0)),
                    "{preset:?}"
                );
                for pixel in map.pixels() {
                    let [r, g, b, a] = pixel.0;
                    assert_eq!([r, r, 1.0].map(f32::to_bits), [g, b, a].map(f32::to_bits));
                    assert!((0.0..=1.0).contains(&r), "{preset:?}");
                }
            }
            assert!(!patterns.contains(&pattern), "{preset:?}");
            assert!(!finishes.contains(&finish), "{preset:?}");
            patterns.push(pattern);
            finishes.push(finish);
        }
        assert_eq!(patterns.len(), 20);
    }
}
