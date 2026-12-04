use super::{
    RendererError, VIEWPORT_COLOR_FORMAT, VIEWPORT_SAMPLE_COUNT, ViewportScene, f32_bytes,
    validate_and_reflect_wgsl,
};
use std::path::{Path, PathBuf};

const SKY_SHADER: &str = include_str!("sky.wgsl");
const SKY_UNIFORM_SIZE: usize = 160;
const CLOUD_NOISE_SIZE: u32 = 32;

pub(super) struct SkyRenderer {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
    noise: wgpu::TextureView,
    sampler: wgpu::Sampler,
    bind_group: Option<wgpu::BindGroup>,
    image_key: Option<(PathBuf, Option<std::time::SystemTime>, u64)>,
    hdr: bool,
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
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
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
            image_key: None,
            hdr: false,
        })
    }

    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        root: &Path,
        scene: &ViewportScene,
    ) -> Result<(), RendererError> {
        let env = &scene.environment;
        let sky_image = if env.enabled {
            env.sky_image.as_str()
        } else {
            ""
        };
        self.prepare_panorama(device, queue, root, sky_image)?;
        let inverse = glam::Mat4::from_cols_array(&scene.view_projection).inverse();
        if !inverse.is_finite() {
            return Err(RendererError::InvalidMesh(
                "sky camera matrix is singular".into(),
            ));
        }
        let mut values = inverse.to_cols_array().to_vec();
        values.extend(env.sky_color);
        values.push(if !env.enabled || env.sky_procedural {
            1.0
        } else {
            0.0
        });
        values.extend([
            if sky_image.is_empty() { 0.0 } else { 1.0 },
            env.rotation_degrees.rem_euclid(360.0) / 360.0,
            env.exposure,
            if self.hdr { 1.0 } else { 0.0 },
        ]);
        values.extend(env.haze_color);
        values.push(if env.enabled { env.haze_density } else { 0.0 });
        values.extend(
            glam::Vec3::from_array(env.sun_direction)
                .normalize()
                .to_array(),
        );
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
        values.extend([env.cloud_scale, 0.0, 0.0, 0.0]);
        debug_assert_eq!(values.len() * size_of::<f32>(), SKY_UNIFORM_SIZE);
        queue.write_buffer(&self.uniform, 0, &f32_bytes(&values));
        Ok(())
    }

    fn prepare_panorama(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        root: &Path,
        sky_image: &str,
    ) -> Result<(), RendererError> {
        let image_path = if sky_image.is_empty() {
            PathBuf::new()
        } else {
            let project = root
                .canonicalize()
                .map_err(|e| RendererError::InvalidMesh(format!("sky project root: {e}")))?;
            let path = project
                .join(sky_image)
                .canonicalize()
                .map_err(|e| RendererError::InvalidMesh(format!("sky image {sky_image}: {e}")))?;
            if !path.starts_with(&project) {
                return Err(RendererError::InvalidMesh(
                    "sky image must stay inside the project".into(),
                ));
            }
            path
        };
        let metadata = if image_path.as_os_str().is_empty() {
            None
        } else {
            Some(
                std::fs::metadata(&image_path)
                    .map_err(|e| RendererError::InvalidMesh(e.to_string()))?,
            )
        };
        let key = (
            image_path.clone(),
            metadata.as_ref().and_then(|m| m.modified().ok()),
            metadata.as_ref().map_or(0, std::fs::Metadata::len),
        );
        if self.image_key.as_ref() != Some(&key) {
            let (width, height, pixels) = if image_path.as_os_str().is_empty() {
                self.hdr = false;
                (1, 1, vec![0.0, 0.0, 0.0, 1.0])
            } else {
                let reader = image::ImageReader::open(&image_path)
                    .map_err(|e| RendererError::InvalidMesh(format!("sky image: {e}")))?
                    .with_guessed_format()
                    .map_err(|e| RendererError::InvalidMesh(e.to_string()))?;
                let hdr = reader.format() == Some(image::ImageFormat::Hdr);
                let mut reader = reader;
                let mut limits = image::Limits::default();
                let max_dimension =
                    super::MAX_RENDER_DIMENSION.min(device.limits().max_texture_dimension_2d);
                limits.max_image_width = Some(max_dimension);
                limits.max_image_height = Some(max_dimension);
                limits.max_alloc = Some(512 * 1024 * 1024);
                reader.limits(limits);
                let image = reader
                    .decode()
                    .map_err(|e| RendererError::InvalidMesh(format!("sky image: {e}")))?
                    .to_rgba32f();
                let (width, height) = image.dimensions();
                if width != height * 2 {
                    return Err(RendererError::InvalidMesh(
                        "sky image must be a 2:1 equirectangular panorama".into(),
                    ));
                }
                self.hdr = hdr;
                (width, height, image.into_raw())
            };
            self.upload(device, queue, width, height, &pixels);
            self.image_key = Some(key);
        }
        Ok(())
    }

    fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        pixels: &[f32],
    ) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rustic-sky-panorama"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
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
            &f32_bytes(pixels),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 16),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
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
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&self.noise),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        }));
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        if let Some(bind_group) = &self.bind_group {
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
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
        env.ambient_color = [0.0, 0.0, 1.0];
        env.ambient_intensity = 1.0;
        let ambient = center(&env);
        assert!(ambient[2] > 100 && ambient[0] == 0 && ambient[1] == 0);
        env.ambient_intensity = 0.0;
        env.sun_intensity = 1.0;
        let sun = center(&env);
        assert!(sun[1] > 100 && sun[0] == 0 && sun[2] == 0);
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
