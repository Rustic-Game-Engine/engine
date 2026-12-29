use super::{
    RendererError, VIEWPORT_COLOR_FORMAT, VIEWPORT_SAMPLE_COUNT, ViewportScene, f32_bytes,
    validate_and_reflect_wgsl,
};
use engine_world::SceneEnvironment;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const SKY_SHADER: &str = include_str!("sky.wgsl");
const SKY_UNIFORM_SIZE: usize = 176;
const CLOUD_NOISE_SIZE: u32 = 32;

pub(super) struct SkyRenderer {
    pub(super) illumination: [[f32; 4]; 512],
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
    noise: wgpu::TextureView,
    sampler: wgpu::Sampler,
    bind_group: Option<wgpu::BindGroup>,
    images: HashMap<String, SkyImage>,
    bound_images: [String; 2],
}

impl SkyRenderer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Result<Self, RendererError> {
        validate_and_reflect_wgsl(SKY_SHADER)?;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rustic-sky-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                panorama_binding(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D3,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                panorama_binding(4),
            ],
        });
        let pipeline = sky_pipeline(device, &layout);
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rustic-sky-uniform"),
            size: SKY_UNIFORM_SIZE as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let noise = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rustic-cloud-noise"),
            size: cloud_noise_extent(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        upload_cloud_noise(queue, &noise);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rustic-cloud-noise-sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Ok(Self {
            pipeline,
            layout,
            uniform,
            noise: noise.create_view(&wgpu::TextureViewDescriptor::default()),
            sampler,
            bind_group: None,
            images: HashMap::new(),
            illumination: [[0.; 4]; 512],
            bound_images: [String::new(), String::new()],
        })
    }

    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        root: &Path,
        scene: &ViewportScene,
        hour: Option<f32>,
        elapsed_seconds: f64,
    ) -> Result<(), RendererError> {
        let env = &scene.environment;
        let paths = if env.enabled {
            env.sky_images()
        } else {
            [""; 4]
        };
        self.prepare_panoramas(device, queue, root, paths)?;
        let sky = SkyBlend::at(env, hour);
        let names = sky.phases.map(|phase| paths[phase]);
        let [first, next] = names.map(|name| &self.images[name]);
        self.illumination = std::array::from_fn(|i| {
            let mut sample = std::array::from_fn(|k| {
                first.lighting[i][k] * (1. - sky.weight) + next.lighting[i][k] * sky.weight
            });
            sample[3] = sky.rotation;
            sample
        });
        if self.bind_group.is_none() || self.bound_images.each_ref().map(String::as_str) != names {
            self.bind_group = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("rustic-sky-bind-group"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&first.view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&self.noise),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(&next.view),
                    },
                ],
            }));
            self.bound_images = names.map(str::to_owned);
        }
        let inverse = glam::Mat4::from_cols_array(&scene.view_projection).inverse();
        if !inverse.is_finite() {
            return Err(RendererError::InvalidMesh(
                "sky camera matrix is singular".into(),
            ));
        }
        let mut values = inverse.to_cols_array().to_vec();
        for ((phase, color), image) in sky.phases.into_iter().zip(sky.colors).zip([first, next]) {
            values.extend(color);
            values.push(
                if image.kind == 0.0 && phase == 2 && (!env.enabled || env.sky_procedural) {
                    3.0 // Built-in daylight sky.
                } else {
                    image.kind
                },
            );
        }
        let sun = glam::Vec3::from_array(env.sun_direction).normalize();
        values.extend([
            (env.rotation_degrees / 360.0 + sky.rotation).rem_euclid(1.0),
            env.exposure,
            sky.weight,
            hour.map_or(1.0, |_| ambient_factor(sun.y)),
        ]);
        values.extend(env.haze_color);
        values.push(if env.enabled { env.haze_density } else { 0.0 });
        values.extend(sun.to_array());
        values.push(0.0);
        values.extend([
            if env.clouds_enabled {
                env.cloud_coverage
            } else {
                0.0
            },
            env.cloud_density,
            env.cloud_altitude,
            env.cloud_thickness,
        ]);
        let drift = env
            .wind
            .filter(|_| env.clouds_enabled)
            .map_or(glam::Vec2::ZERO, |wind| {
                let lattice = wind.displacement_at(elapsed_seconds) / f64::from(env.cloud_scale);
                let wrap = 4.0 * f64::from(CLOUD_NOISE_SIZE);
                glam::DVec2::from_array(lattice.to_array().map(|v| v.rem_euclid(wrap))).as_vec2()
            });
        values.extend([env.cloud_scale, drift.x, drift.y, 0.0]);
        debug_assert_eq!(values.len() * size_of::<f32>(), SKY_UNIFORM_SIZE);
        queue.write_buffer(&self.uniform, 0, &f32_bytes(&values));
        Ok(())
    }

    fn prepare_panoramas(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        root: &Path,
        paths: [&str; 4],
    ) -> Result<(), RendererError> {
        self.images.retain(|name, _| paths.contains(&name.as_str()));
        let project = if paths.iter().any(|path| !path.is_empty()) {
            root.canonicalize()
                .map_err(|e| RendererError::InvalidMesh(format!("sky project root: {e}")))?
        } else {
            PathBuf::new()
        };
        // Load each phase once up front so the clock can cross a phase without an upload.
        for name in paths {
            let stamp = ImageStamp::read(&project, name)?;
            if self
                .images
                .get(name)
                .is_some_and(|image| image.stamp == stamp)
            {
                continue;
            }
            self.bind_group = None;
            self.images
                .insert(name.to_owned(), SkyImage::load(device, queue, stamp)?);
        }
        Ok(())
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        if let Some(bind_group) = &self.bind_group {
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

fn panorama_binding(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn smoothstep(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

struct SkyBlend {
    phases: [usize; 2],
    colors: [[f32; 3]; 2],
    rotation: f32,
    weight: f32,
}

impl SkyBlend {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the cycle hour is in [0, 24) and the phase index truncates to 0–3"
    )]
    fn at(env: &SceneEnvironment, hour: Option<f32>) -> Self {
        let Some(hour) = hour else {
            return Self {
                phases: [2, 2],
                colors: [env.sky_color; 2],
                rotation: 0.0,
                weight: 0.0,
            };
        };
        let phase = hour / 6.0;
        let first = phase as usize;
        let next = (first + 1) % 4;
        let palette = [
            [0.005, 0.008, 0.025],
            [0.52, 0.24, 0.15],
            env.sky_color,
            [0.39, 0.13, 0.14],
        ];
        Self {
            phases: [first, next],
            colors: [palette[first], palette[next]],
            rotation: hour / 24.0 * f32::from(env.time.sky_turns_per_day),
            weight: smoothstep(phase.fract()),
        }
    }
}

fn daylight_factor(altitude: f32) -> f32 {
    smoothstep(altitude.clamp(0.0, 1.0))
}

fn ambient_factor(altitude: f32) -> f32 {
    0.2 + 0.8 * daylight_factor(altitude)
}

pub(super) fn apply_time_lighting(env: &mut SceneEnvironment, hour: f32) {
    let angle = (hour - 6.0) / 24.0 * std::f32::consts::TAU;
    let (altitude, east) = angle.sin_cos();
    let horizon = glam::Vec3::new(env.sun_direction[0], 0.0, env.sun_direction[2])
        .try_normalize()
        .unwrap_or(glam::Vec3::X);
    env.sun_direction = (horizon * east + glam::Vec3::Y * altitude).to_array();
    env.ambient_intensity *= ambient_factor(altitude);
    env.sun_intensity *= daylight_factor(altitude);
}

#[derive(PartialEq, Eq)]
struct ImageStamp {
    path: PathBuf,
    modified: Option<SystemTime>,
    size: u64,
}

impl ImageStamp {
    fn read(project: &Path, name: &str) -> Result<Self, RendererError> {
        if name.is_empty() {
            return Ok(Self {
                path: PathBuf::new(),
                modified: None,
                size: 0,
            });
        }
        let path = project
            .join(name)
            .canonicalize()
            .map_err(|e| RendererError::InvalidMesh(format!("sky image {name}: {e}")))?;
        if !path.starts_with(project) {
            return Err(RendererError::InvalidMesh(
                "sky image must stay inside the project".into(),
            ));
        }
        let metadata = std::fs::metadata(&path)
            .map_err(|e| RendererError::InvalidMesh(format!("sky image {name}: {e}")))?;
        Ok(Self {
            path,
            modified: metadata.modified().ok(),
            size: metadata.len(),
        })
    }
}

struct SkyImage {
    lighting: [[f32; 4]; 512],
    stamp: ImageStamp,
    view: wgpu::TextureView,
    /// Uniform encoding of the texture: 0 = absent, 1 = sRGB, 2 = linear HDR.
    kind: f32,
}

impl SkyImage {
    fn load(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        stamp: ImageStamp,
    ) -> Result<Self, RendererError> {
        let (width, height, kind, format, bytes_per_pixel, pixels) = if stamp
            .path
            .as_os_str()
            .is_empty()
        {
            (
                1,
                1,
                0.0,
                wgpu::TextureFormat::Rgba8Unorm,
                4,
                vec![0, 0, 0, 255],
            )
        } else {
            let image_error = |error: std::io::Error| {
                RendererError::InvalidMesh(format!("sky image {}: {error}", stamp.path.display()))
            };
            let mut reader = image::ImageReader::open(&stamp.path)
                .and_then(image::ImageReader::with_guessed_format)
                .map_err(image_error)?;
            let hdr = reader.format() == Some(image::ImageFormat::Hdr);
            let mut limits = image::Limits::default();
            let max_dimension =
                super::MAX_RENDER_DIMENSION.min(device.limits().max_texture_dimension_2d);
            limits.max_image_width = Some(max_dimension);
            limits.max_image_height = Some(max_dimension);
            limits.max_alloc = Some(512 * 1024 * 1024);
            reader.limits(limits);
            let image = reader.decode().map_err(|error| {
                RendererError::InvalidMesh(format!("sky image {}: {error}", stamp.path.display()))
            })?;
            let (width, height) = (image.width(), image.height());
            if width != height * 2 {
                return Err(RendererError::InvalidMesh(format!(
                    "sky image {} must be a 2:1 equirectangular panorama",
                    stamp.path.display()
                )));
            }
            if hdr || image.color().bytes_per_pixel() / image.color().channel_count() > 1 {
                (
                    width,
                    height,
                    if hdr { 2.0 } else { 1.0 },
                    wgpu::TextureFormat::Rgba32Float,
                    16,
                    f32_bytes(&image.into_rgba32f().into_raw()),
                )
            } else {
                (
                    width,
                    height,
                    1.0,
                    wgpu::TextureFormat::Rgba8Unorm,
                    4,
                    image.into_rgba8().into_raw(),
                )
            }
        };
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rustic-sky-panorama"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * bytes_per_pixel),
                rows_per_image: Some(height),
            },
            size,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let lighting = panorama_lighting(width, height, kind, bytes_per_pixel, &pixels);
        Ok(Self {
            lighting,
            stamp,
            view,
            kind,
        })
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "texture dimensions fit in the exact integer range of f32"
)]
fn panorama_lighting(
    width: u32,
    height: u32,
    kind: f32,
    bytes_per_pixel: u32,
    pixels: &[u8],
) -> [[f32; 4]; 512] {
    // Solid-angle weighted linear radiance. Downsample once per panorama,
    // including small, bright light sources in the average.
    let mut lighting = [[0_f32; 4]; 512];
    if kind > 0. {
        for y in 0..height {
            let weight = ((y as f32 + 0.5) * std::f32::consts::PI / height as f32).sin();
            for x in 0..width {
                let bin = &mut lighting[((y * 16 / height) * 32 + x * 32 / width) as usize];
                let start = ((y * width + x) * bytes_per_pixel) as usize;
                for k in 0..3 {
                    let value = if bytes_per_pixel == 16 {
                        let offset = start + k * 4;
                        f32::from_le_bytes(std::array::from_fn(|b| pixels[offset + b]))
                    } else {
                        f32::from(pixels[start + k]) / 255.
                    };
                    bin[k] += weight
                        * if kind > 1.5 {
                            value
                        } else {
                            super::srgb_channel_linear(value)
                        };
                }
                bin[3] += weight;
            }
        }
        for bin in &mut lighting {
            for k in 0..3 {
                bin[k] /= bin[3].max(1e-8);
            }
        }
        // Tiny test or preview panoramas can span multiple bins per pixel.
        let original = lighting;
        for (i, bin) in (0_u32..).zip(lighting.iter_mut()) {
            if bin[3] == 0. {
                let x = (i % 32) * width / 32;
                let y = (i / 32) * height / 16;
                *bin = original[((y * 16 / height) * 32 + x * 32 / width) as usize];
            }
        }
    }
    lighting
}

fn cloud_noise_extent() -> wgpu::Extent3d {
    wgpu::Extent3d {
        width: CLOUD_NOISE_SIZE,
        height: CLOUD_NOISE_SIZE,
        depth_or_array_layers: CLOUD_NOISE_SIZE,
    }
}

fn upload_cloud_noise(queue: &wgpu::Queue, texture: &wgpu::Texture) {
    let mut state = 0x74de_37a9_u32;
    let bytes: Vec<u8> = (0..CLOUD_NOISE_SIZE.pow(3))
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state.to_le_bytes()[3]
        })
        .collect();
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(CLOUD_NOISE_SIZE),
            rows_per_image: Some(CLOUD_NOISE_SIZE),
        },
        cloud_noise_extent(),
    );
}

fn sky_pipeline(
    device: &wgpu::Device,
    bind_layout: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("rustic-viewport-wgsl"),
        source: wgpu::ShaderSource::Wgsl(SKY_SHADER.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("rustic-viewport-pipeline-layout"),
        bind_group_layouts: &[Some(bind_layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("rustic-sky-pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            // Engine primitive meshes use clockwise winding when viewed from the
            // side their normals point toward. Match that convention so the
            // exterior is front-facing and back-face culling hides interiors.
            front_face: wgpu::FrontFace::Cw,
            cull_mode: None,
            ..wgpu::PrimitiveState::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: super::VIEWPORT_DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: VIEWPORT_SAMPLE_COUNT,
            ..wgpu::MultisampleState::default()
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: VIEWPORT_COLOR_FORMAT,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BackendRequest, SceneViewportRenderer};

    fn scene(env: engine_world::SceneEnvironment) -> ViewportScene {
        ViewportScene {
            default_sky: false,
            environment: env,
            camera_position: [0.0; 3],
            view_projection: glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0)
                .to_cols_array(),
            meshes: Vec::new(),
            lights: Vec::new(),
            guides: Vec::new(),
            grid_vertices: Vec::new(),
            clear_color: [0.0, 0.0, 0.0, 1.0],
        }
    }

    #[test]
    fn sky_shader_validates() {
        validate_and_reflect_wgsl(SKY_SHADER).unwrap();
    }

    #[test]
    fn sky_cycle_crossfades_in_linear_space_and_rotates_across_midnight() {
        use engine_world::SceneTimeSettings;
        let root = std::env::temp_dir().join(format!("rustic-sky-cycle-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        for (name, color) in [
            ("night.png", [0u8, 0, 255, 255]),
            ("sunrise.png", [255, 0, 0, 255]),
            ("day.png", [0, 255, 0, 255]),
            ("sunset.png", [255, 255, 0, 255]),
        ] {
            image::RgbaImage::from_pixel(8, 4, image::Rgba(color))
                .save(root.join(name))
                .unwrap();
        }
        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        renderer.set_environment_root(&root);
        let mut scene = scene(SceneEnvironment {
            enabled: true,
            sky_image: "day.png".into(),
            time: SceneTimeSettings {
                enabled: true,
                start_hour: 0.0,
                cycle_seconds: 24.0,
                night_image: "night.png".into(),
                sunrise_image: "sunrise.png".into(),
                sunset_image: "sunset.png".into(),
                ..Default::default()
            },
            ..Default::default()
        });

        let mut render = |scene: &ViewportScene, seconds| {
            renderer
                .render_at_time(16, 16, scene, seconds)
                .unwrap()
                .unwrap()
                .rgba8
        };
        for (seconds, expected) in [
            (0.0, [0u8, 0, 255, 255]),
            (3.0, [188, 0, 188, 255]),
            (6.0, [255, 0, 0, 255]),
            (12.0, [0, 255, 0, 255]),
            (18.0, [255, 255, 0, 255]),
            (24.0, [0, 0, 255, 255]),
        ] {
            assert!(
                render(&scene, seconds)[..4]
                    .iter()
                    .zip(expected)
                    .all(|(actual, expected)| actual.abs_diff(expected) <= 1)
            );
        }
        let striped = image::RgbaImage::from_fn(16, 8, |x, _| {
            if x < 8 {
                image::Rgba([255, 0, 0, 255])
            } else {
                image::Rgba([0, 255, 0, 255])
            }
        });
        striped.save(root.join("striped.png")).unwrap();
        scene.environment.sky_image = "striped.png".into();
        scene.environment.time.night_image = "striped.png".into();
        scene.environment.time.sunrise_image = "striped.png".into();
        scene.environment.time.sunset_image = "striped.png".into();
        let midnight = render(&scene, 0.0);
        assert_ne!(midnight, render(&scene, 12.0));
        assert_eq!(midnight, render(&scene, 24.0));
        assert!(
            render(&scene, 23.999)
                .iter()
                .zip(&midnight)
                .all(|(a, b)| a.abs_diff(*b) <= 2)
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn default_sky_uses_the_game_camera_and_skips_stock_2d_scenes() {
        use engine_world::{
            Camera, CameraProjection, EntitySnapshot, Primitive, SceneWorld, WorldCommand,
        };

        let mut world = SceneWorld::new();
        assert!(!crate::game_scene(&world, 1.0).default_sky);
        let camera = EntitySnapshot {
            camera: Some(Camera {
                projection: CameraProjection::Orthographic {
                    vertical_size: 10.0,
                    near: 0.01,
                    far: 100.0,
                },
                ..Camera::default()
            }),
            ..EntitySnapshot::default()
        };
        world
            .apply_commands(&[WorldCommand::Spawn(Box::new(camera))])
            .unwrap();
        world.propagate_transforms();
        assert!(crate::game_scene(&world, 1.0).default_sky);

        world
            .apply_commands(&[WorldCommand::Spawn(Box::new(EntitySnapshot {
                primitive: Some(Primitive::Rectangle2d { size: [2.0, 1.0] }),
                ..EntitySnapshot::default()
            }))])
            .unwrap();
        world.propagate_transforms();
        assert!(!crate::game_scene(&world, 1.0).default_sky);
    }

    #[test]
    fn wind_advects_clouds_over_play_time() {
        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        let mut scene = scene(engine_world::SceneEnvironment {
            clouds_enabled: true,
            wind: Some(engine_world::SceneWind::default()),
            ..engine_world::SceneEnvironment::default()
        });
        scene.default_sky = true;
        let mut pixels = |scene: &ViewportScene, time| {
            renderer
                .render_at_time(64, 64, scene, time)
                .unwrap()
                .unwrap()
                .rgba8
        };
        let start = pixels(&scene, 0.0);
        assert_ne!(start, pixels(&scene, 35.0));
        scene.environment.wind = None;
        assert_eq!(pixels(&scene, 35.0), start);
    }

    #[test]
    fn volumetric_clouds_respond_to_settings_and_viewpoint() {
        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        let mut scene = scene(engine_world::SceneEnvironment::default());
        scene.default_sky = true;
        let mut pixels =
            |scene: &ViewportScene| renderer.render(64, 64, scene).unwrap().unwrap().rgba8;
        let clear = pixels(&scene);
        assert_ne!(
            &clear[..4],
            &clear[63 * 64 * 4..][..4],
            "daylight has a vertical gradient"
        );

        scene.environment.clouds_enabled = true;
        let clouds = pixels(&scene);
        assert_ne!(clouds, clear);
        scene.environment.cloud_density = 0.0;
        assert_eq!(pixels(&scene), clear);
        scene.environment.cloud_density = 1.0;
        scene.environment.cloud_coverage = 1.0;
        assert_ne!(pixels(&scene), clouds);
        scene.environment.cloud_coverage = 0.55;
        for (altitude, thickness, scale) in [
            (400.0, 90.0, 240.0),
            (180.0, 25.0, 240.0),
            (180.0, 90.0, 100.0),
        ] {
            scene.environment.cloud_altitude = altitude;
            scene.environment.cloud_thickness = thickness;
            scene.environment.cloud_scale = scale;
            assert_ne!(pixels(&scene), clouds);
        }
        scene.environment.cloud_scale = 240.0;
        scene.camera_position = [600.0, 0.0, 0.0];
        scene.view_projection = (glam::Mat4::from_cols_array(&scene.view_projection)
            * glam::Mat4::from_translation(-glam::Vec3::from_array(scene.camera_position)))
        .to_cols_array();
        assert_ne!(pixels(&scene), clouds);

        scene.environment.sky_hidden = true;
        assert!(
            pixels(&scene)
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [0, 0, 0, 255])
        );
    }

    #[test]
    fn environment_lighting_and_haze_change_geometry_pixels() {
        use engine_world::{
            Camera, EntitySnapshot, LocalTransform, Primitive, SceneEnvironment, SceneWorld,
            WorldCommand,
        };
        let mut world = SceneWorld::new();
        world
            .apply_commands(&[
                WorldCommand::Spawn(Box::new(EntitySnapshot {
                    camera: Some(Camera::default()),
                    local_transform: LocalTransform {
                        translation: glam::Vec3::new(0.0, 0.0, -5.0),
                        ..LocalTransform::IDENTITY
                    },
                    ..EntitySnapshot::default()
                })),
                WorldCommand::Spawn(Box::new(EntitySnapshot {
                    primitive: Some(Primitive::Cube { size: 2.0 }),
                    ..EntitySnapshot::default()
                })),
            ])
            .unwrap();
        world.propagate_transforms();
        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        let mut env = SceneEnvironment {
            enabled: true,
            ambient_intensity: 0.0,
            sun_color: [0.0, 1.0, 0.0],
            sun_direction: [0.0, 0.0, -1.0],
            ..SceneEnvironment::default()
        };
        let root = std::env::temp_dir().join(format!("rustic-irradiance-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        image::codecs::hdr::HdrEncoder::new(std::fs::File::create(root.join("light.hdr")).unwrap())
            .encode(&[image::Rgb([2., 0., 0.]); 8], 4, 2)
            .unwrap();
        renderer.set_environment_root(&root);
        let mut center = |env: &SceneEnvironment| {
            world
                .apply_commands(&[WorldCommand::SetEnvironment(env.clone())])
                .unwrap();
            let scene = crate::game_scene(&world, 1.0);
            assert_eq!(scene.environment, *env);
            let frame = renderer.render(32, 32, &scene).unwrap().unwrap();
            frame.rgba8[(16 * 32 + 16) * 4..(16 * 32 + 16) * 4 + 3].to_vec()
        };
        assert_eq!(center(&env), vec![0, 0, 0]);
        env.sky_image = "light.hdr".into();
        env.hdri_intensity = 1.;
        let lit = center(&env);
        assert!(lit[0] > 100 && lit[1] == 0 && lit[2] == 0);
        env.hdri_intensity = 0.;
        env.sky_image.clear();
        env.ambient_color = [0.0, 0.0, 1.0];
        env.ambient_intensity = 1.0;
        let ambient = center(&env);
        assert!(ambient[2] > 100 && ambient[0] == 0 && ambient[1] == 0);
        env.ambient_intensity = 0.0;
        env.sun_intensity = 1.0;
        let sun = center(&env);
        assert!(sun[1] > 100 && sun[0] == 0 && sun[2] == 0);
        env.scattering = 0.25;
        assert_ne!(center(&env), sun);
        env.scattering = 0.;
        env.haze_density = 10.0;
        env.haze_color = [1.0, 0.0, 0.0];
        let haze = center(&env);
        assert!(haze[0] > 250 && haze[1] < 5 && haze[2] < 5);
        env.haze_start = 100.0;
        assert_eq!(center(&env), sun);
    }

    #[test]
    fn sky_pixels_follow_scene_color_panorama_rotation_and_exposure() {
        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        let mut scene = scene(engine_world::SceneEnvironment {
            enabled: true,
            sky_color: [0.2, 0.4, 0.6],
            ..Default::default()
        });
        let frame = renderer.render(32, 32, &scene).unwrap().unwrap();
        assert!(
            frame
                .rgba8
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[0].abs_diff(124) <= 1
                    && p[1].abs_diff(170) <= 1
                    && p[2].abs_diff(203) <= 1)
        );
        let root = std::env::temp_dir().join(format!("rustic-sky-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut panorama = image::RgbaImage::new(16, 8);
        for (x, _, pixel) in panorama.enumerate_pixels_mut() {
            *pixel = if x < 8 {
                image::Rgba([180, 0, 0, 255])
            } else {
                image::Rgba([0, 180, 0, 255])
            };
        }
        panorama.save(root.join("sky.png")).unwrap();
        renderer.set_environment_root(&root);
        scene.environment.sky_image = "sky.png".into();
        let base = renderer.render(32, 32, &scene).unwrap().unwrap().rgba8;
        assert!(
            base.as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[0] == 180 || p[1] == 180),
            "ordinary panorama colors must survive the linear round trip"
        );
        scene.environment.rotation_degrees = 180.0;
        let rotated = renderer.render(32, 32, &scene).unwrap().unwrap().rgba8;
        assert_ne!(base, rotated);
        scene.view_projection = (glam::Mat4::from_cols_array(&scene.view_projection)
            * glam::Mat4::from_translation(glam::Vec3::new(-3.0, 2.0, -5.0)))
        .to_cols_array();
        let translated = renderer.render(32, 32, &scene).unwrap().unwrap().rgba8;
        assert!(
            rotated
                .iter()
                .zip(&translated)
                .all(|(a, b)| a.abs_diff(*b) <= 1),
            "sky must stay at infinity"
        );
        scene.environment.exposure = -2.0;
        let darker = renderer.render(32, 32, &scene).unwrap().unwrap().rgba8;
        assert!(
            darker.iter().map(|v| u64::from(*v)).sum::<u64>()
                < translated.iter().map(|v| u64::from(*v)).sum::<u64>()
        );
        image::codecs::hdr::HdrEncoder::new(std::fs::File::create(root.join("sky.hdr")).unwrap())
            .encode(&[image::Rgb([4.0, 1.0, 0.25]); 8], 4, 2)
            .unwrap();
        scene.environment.sky_image = "sky.hdr".into();
        scene.environment.exposure = 0.0;
        let hdr = renderer.render(32, 32, &scene).unwrap().unwrap();
        assert!(
            hdr.rgba8
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[0].abs_diff(231) <= 1
                    && p[1].abs_diff(188) <= 1
                    && p[2].abs_diff(124) <= 1),
            "HDR sky highlights must be compressed and display encoded"
        );
        scene.environment.sky_image = "missing.png".into();
        assert!(
            renderer
                .render(32, 32, &scene)
                .unwrap_err()
                .to_string()
                .contains("sky image")
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
