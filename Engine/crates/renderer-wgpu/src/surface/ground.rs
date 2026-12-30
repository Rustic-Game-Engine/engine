//! Built-in terrain assets have power-of-two dimensions and eight-bit samples.
//! Upload one plane at a time without expanding all layers into float buffers.
use super::{RendererError, SurfaceTextures, TextureMap};

pub(super) fn bundled(material: &SurfaceTextures) -> bool {
    material.terrain_layer != 0
        && material.pbr
        && material.orm_map.is_none()
        && matches!(material.terrain_resolution, 256 | 512 | 1024 | 2048)
        && material.maps.contains_key(&TextureMap::BaseColor)
        && material
            .maps
            .values()
            .all(|path| crate::terrain_maps::embedded(path).is_some())
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "sRGB decode maps the byte domain back to 0 through 255"
)]
fn linear(byte: u8) -> u8 {
    let v = f32::from(byte) / 255.;
    let value = if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    };
    (value * 255.).round() as u8
}

// Reuse the beginning of the source plane for the next mip. All input
// texels for a pixel are consumed before the destination can overwrite them.
fn halve(data: &mut Vec<u8>, width: usize) {
    for y in 0..width / 2 {
        for x in 0..width / 2 {
            let src = (y * width + x) * 8;
            let dst = (y * (width / 2) + x) * 4;
            for channel in 0..4 {
                let a = src + channel;
                let b = a + width * 4;
                let sum = u16::from(data[a])
                    + u16::from(data[a + 4])
                    + u16::from(data[b])
                    + u16::from(data[b + 4]);
                data[dst + channel] = ((sum + 2) / 4).to_le_bytes()[0];
            }
        }
    }
    data.truncate(width * width);
}

pub(super) fn upload(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    material: &SurfaceTextures,
) -> Result<(), RendererError> {
    let mut lut = [0; 256];
    for byte in 0..=255_u8 {
        lut[usize::from(byte)] = linear(byte);
    }
    for (i, kind) in TextureMap::ALL.iter().enumerate() {
        let Some(path) = material.maps.get(kind) else {
            continue;
        };
        let key = if texture.width() > 512 {
            path.replacen("terrain/", "terrain/high/", 1)
        } else {
            path.clone()
        };
        let bytes = crate::terrain_maps::embedded(&key)
            .ok_or_else(|| RendererError::InvalidMesh(key.clone()))?;
        let image = image::load_from_memory(bytes)
            .map_err(|e| RendererError::InvalidMesh(e.to_string()))?
            .into_rgba8();
        let mut width = image.width();
        if image.height() != width || !width.is_power_of_two() || width < texture.width() {
            return Err(RendererError::InvalidMesh(key));
        }
        let mut data = image.into_raw();
        if kind.is_color() {
            for pixel in data.as_chunks_mut::<4>().0 {
                for c in &mut pixel[..3] {
                    *c = lut[usize::from(*c)];
                }
            }
        }
        let mut level = 0;
        loop {
            if width <= texture.width() {
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture,
                        mip_level: level,
                        origin: wgpu::Origin3d {
                            x: 0,
                            y: 0,
                            z: u32::try_from(i).unwrap_or_default(),
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    &data,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(width * 4),
                        rows_per_image: Some(width),
                    },
                    wgpu::Extent3d {
                        width,
                        height: width,
                        depth_or_array_layers: 1,
                    },
                );
                level += 1;
                if level == texture.mip_level_count() {
                    break;
                }
            }
            halve(&mut data, width as usize);
            width /= 2;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn terrain_mips_average_distinct_blocks_in_place() {
        let mut data: Vec<u8> = (0..16).flat_map(|i| [i * 4, 0, 80, 255]).collect();
        super::halve(&mut data, 4);
        assert_eq!(
            data,
            [
                10, 0, 80, 255, 18, 0, 80, 255, 42, 0, 80, 255, 50, 0, 80, 255
            ]
        );
        super::halve(&mut data, 2);
        assert_eq!(data, [30, 0, 80, 255]);
    }
}
