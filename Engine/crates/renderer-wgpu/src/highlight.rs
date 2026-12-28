//! Authored highlights composite a screen-space silhouette over the scene.
//! The depth capture and silhouette share rasterization and material cutouts.
use super::{
    BackendContext, CachedViewportMesh, HashMap, VIEWPORT_DEPTH_FORMAT, ViewportScene,
    depth::DepthCapture, f32_bytes, mesh_can_deform, surface::SurfaceCache,
};

const COMPOSITE_SHADER: &str = r"
struct Settings {
    outline: vec4<f32>,
    fill: vec4<f32>,
    thickness: f32,
    always_on_top: u32,
};
@group(0) @binding(0) var silhouette: texture_2d<f32>;
@group(0) @binding(1) var scene_depth: texture_2d<f32>;
@group(0) @binding(2) var<uniform> settings: Settings;

@vertex fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}

fn depth24(rgb: vec3<f32>) -> f32 {
    return dot(round(rgb * 255.0), vec3<f32>(1.0, 256.0, 65536.0));
}

fn visible(point: vec2<i32>, center_depth: f32) -> bool {
    if any(point < vec2<i32>(0)) || any(point >= vec2<i32>(textureDimensions(silhouette))) {
        return false;
    }
    let candidate = textureLoad(silhouette, point, 0);
    if candidate.a == 0.0 {
        return false;
    }
    if settings.always_on_top != 0u {
        return true;
    }
    // Check both ends of the dilation so a foreground surface hides the border
    // as well as the silhouette. Allow two RGB24 steps for depth quantization.
    return depth24(candidate.rgb) <= min(center_depth, depth24(textureLoad(scene_depth, point, 0).rgb)) + 2.0;
}

@fragment fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let point = vec2<i32>(position.xy);
    if textureLoad(silhouette, point, 0).a != 0.0 {
        return settings.fill;
    }
    if settings.outline.a == 0.0 {
        return vec4<f32>(0.0);
    }
    let center_depth = depth24(textureLoad(scene_depth, point, 0).rgb);
    let radius = max(settings.thickness, 1.0);
    // Sample outwards from the nearest ring. Round to pixel centers.
    let rings = u32(min(ceil(radius), 4.0));
    for (var ring = 1u; ring <= rings; ring += 1u) {
        let distance = radius * f32(ring) / f32(rings);
        for (var index = 0u; index < 32u; index += 1u) {
            let angle = f32(index) * 6.2831853 / 32.0;
            let offset = vec2<i32>(round(vec2<f32>(cos(angle), sin(angle)) * distance));
            if visible(point + offset, center_depth) {
                return settings.outline * vec4<f32>(1.0, 1.0, 1.0, min(settings.thickness, 1.0));
            }
        }
    }
    return vec4<f32>(0.0);
}
";

struct Targets {
    size: (u32, u32),
    silhouette: wgpu::TextureView,
    depth: wgpu::TextureView,
}

struct HighlightGroup {
    uniform: wgpu::Buffer,
    bindings: wgpu::BindGroup,
}

pub(super) struct Highlights {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    targets: Option<Targets>,
    groups: Vec<HighlightGroup>,
}

impl Highlights {
    pub fn new(device: &wgpu::Device) -> Self {
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Highlight composite bindings"),
            entries: &[
                texture(0),
                texture(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Highlight composite"),
            source: wgpu::ShaderSource::Wgsl(COMPOSITE_SHADER.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Highlight composite layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Highlight composite"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            layout,
            targets: None,
            groups: Vec::new(),
        }
    }

    #[allow(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "each silhouette and composite pass shares the viewport resources"
    )]
    pub fn encode(
        &mut self,
        context: &BackendContext,
        encoder: &mut wgpu::CommandEncoder,
        scene: &ViewportScene,
        meshes: &HashMap<u64, CachedViewportMesh>,
        surfaces: &SurfaceCache,
        depth_capture: &DepthCapture,
        output: &wgpu::TextureView,
        size: (u32, u32),
    ) {
        let Some(scene_depth) = depth_capture.view() else {
            return;
        };
        let highlights = [false, true].into_iter().flat_map(|always_on_top| {
            scene.meshes.iter().filter_map(move |mesh| {
                let highlight = mesh.highlight?;
                if highlight.always_on_top != always_on_top {
                    return None;
                }
                let outline_alpha =
                    if highlight.outline_enabled && highlight.outline_thickness > 0.0 {
                        1.0 - highlight.outline_transparency
                    } else {
                        0.0
                    };
                let fill_alpha = if always_on_top && highlight.fill_enabled {
                    1.0 - highlight.fill_transparency
                } else {
                    0.0
                };
                (outline_alpha > 0.0 || fill_alpha > 0.0).then_some((
                    mesh,
                    highlight,
                    outline_alpha,
                    fill_alpha,
                ))
            })
        });
        let mut highlights = highlights.peekable();
        if highlights.peek().is_none() {
            self.groups.clear();
            return;
        }
        if self
            .targets
            .as_ref()
            .is_none_or(|target| target.size != size)
        {
            self.targets = Some(Targets::new(&context.device, size));
            self.groups.clear();
        }
        let targets = self.targets.as_ref().expect("Highlight targets prepared");
        let mut used = 0;
        for (mesh, highlight, outline_alpha, fill_alpha) in highlights {
            let Some(gpu) = meshes.get(&mesh.mesh_key) else {
                continue;
            };
            let Some(scissor) =
                composite_bounds(scene, mesh, gpu, size, highlight.outline_thickness)
            else {
                continue;
            };
            if used == self.groups.len() {
                let uniform = context.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Highlight settings"),
                    size: 48,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let bindings = context
                    .device
                    .create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("Highlight composite"),
                        layout: &self.layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(&targets.silhouette),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(scene_depth),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: uniform.as_entire_binding(),
                            },
                        ],
                    });
                self.groups.push(HighlightGroup { uniform, bindings });
            }
            let group = &self.groups[used];
            used += 1;
            let [r, g, b] = highlight.outline_color;
            let [fr, fg, fb] = highlight.fill_color;
            let mut bytes = f32_bytes(&[
                r,
                g,
                b,
                outline_alpha,
                fr,
                fg,
                fb,
                fill_alpha,
                highlight.outline_thickness,
            ]);
            bytes.extend_from_slice(&u32::from(highlight.always_on_top).to_le_bytes());
            context.queue.write_buffer(&group.uniform, 0, &bytes);
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Highlight silhouette"),
                    color_attachments: &[Some(color_attachment(
                        &targets.silhouette,
                        wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    ))],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &targets.depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                depth_capture.draw_mesh(&mut pass, mesh, gpu, surfaces, true);
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Highlight composite"),
                color_attachments: &[Some(color_attachment(output, wgpu::LoadOp::Load))],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group.bindings, &[]);
            pass.set_scissor_rect(scissor.0, scissor.1, scissor.2, scissor.3);
            pass.draw(0..3, 0..1);
        }
        self.groups.truncate(used);
    }
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "scissor coordinates are rounded and clamped to the bounded viewport"
)]
fn composite_bounds(
    scene: &ViewportScene,
    mesh: &super::ViewportMesh,
    gpu: &CachedViewportMesh,
    (width, height): (u32, u32),
    thickness: f32,
) -> Option<(u32, u32, u32, u32)> {
    use glam::{Mat4, Vec2, Vec3};

    let full_view = Some((0, 0, width, height));
    if mesh_can_deform(mesh) {
        return full_view;
    }
    let clip = Mat4::from_cols_array(&scene.view_projection) * Mat4::from_cols_array(&mesh.model);
    let mut min = Vec2::splat(f32::INFINITY);
    let mut max = Vec2::splat(f32::NEG_INFINITY);
    for x in [-1.0, 1.0] {
        for y in [-1.0, 1.0] {
            for z in [-1.0, 1.0] {
                let corner = gpu.bounds.center + gpu.bounds.extent * Vec3::new(x, y, z);
                let point = clip * corner.extend(1.0);
                if point.w <= 0.0 || !point.is_finite() {
                    return full_view;
                }
                let pixel = Vec2::new(point.x, -point.y) / point.w;
                min = min.min(pixel);
                max = max.max(pixel);
            }
        }
    }
    let size = Vec2::new(width as f32, height as f32);
    let padding = Vec2::splat(thickness.ceil() + 2.0);
    let min = ((min * 0.5 + 0.5) * size - padding)
        .floor()
        .clamp(Vec2::ZERO, size);
    let max = ((max * 0.5 + 0.5) * size + padding)
        .ceil()
        .clamp(Vec2::ZERO, size);
    let size = max - min;
    (size.x > 0.0 && size.y > 0.0).then_some((
        min.x as u32,
        min.y as u32,
        size.x as u32,
        size.y as u32,
    ))
}

impl Targets {
    fn new(device: &wgpu::Device, size: (u32, u32)) -> Self {
        let make = |label, format, usage| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: size.0,
                        height: size.1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        Self {
            size,
            silhouette: make(
                "Highlight silhouette",
                wgpu::TextureFormat::Rgba8Unorm,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            ),
            depth: make(
                "Highlight silhouette depth",
                VIEWPORT_DEPTH_FORMAT,
                wgpu::TextureUsages::RENDER_ATTACHMENT,
            ),
        }
    }
}

fn color_attachment(
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
) -> wgpu::RenderPassColorAttachment<'_> {
    wgpu::RenderPassColorAttachment {
        view,
        resolve_target: None,
        ops: wgpu::Operations {
            load,
            store: wgpu::StoreOp::Store,
        },
        depth_slice: None,
    }
}
