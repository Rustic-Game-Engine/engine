//! Concrete wgpu backend. No type from the implementation dependency appears in the public API.

mod decals;
mod depth;
mod effects;
mod gpu_particles;
mod highlight;
mod material;
mod outline;
mod post;
mod probe_capture;
mod reflections;
mod shadows;
pub use shadows::ShadowStats;
#[cfg(test)]
mod webgl_compat;
pub use probe_capture::ReflectionProbeReadback;
mod sky;
mod terrain;
pub mod terrain_maps;
pub use terrain::{append_terrain, append_terrain_at, append_terrain_preview};
mod sprites;
mod surface;

#[cfg(not(target_os = "emscripten"))]
use engine_rhi::SurfaceState;
use engine_rhi::{
    BindingKind, RendererBackend, ShaderBinding, ShaderReflection, ShaderStage, SurfaceLifecycle,
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;
use thiserror::Error;
use wgpu::util::DeviceExt as _;

/// Hard cap for offscreen fixture dimensions and frame-transport allocations.
pub const MAX_RENDER_DIMENSION: u32 = 8_192;

// Shared by viewport pipelines and their color/depth attachments.
const VIEWPORT_SAMPLE_COUNT: u32 = 4;
pub(crate) const VIEWPORT_COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const VIEWPORT_DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth24PlusStencil8;
const SELECTION_STENCIL: u32 = 1;
const SELECTION_OUTLINE_WIDTH_PIXELS: f32 = 3.0;

const MESH_SHADER: &str = r"
struct Uniforms {
    model_view_projection: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> uniforms: Uniforms;
@group(0) @binding(1) var mesh_texture: texture_2d<f32>;
@group(0) @binding(2) var mesh_sampler: sampler;

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(input: VertexInput) -> VertexOutput {
    var output: VertexOutput;
    output.position = uniforms.model_view_projection * vec4<f32>(input.position, 1.0);
    output.uv = input.uv;
    return output;
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    return textureSample(mesh_texture, mesh_sampler, input.uv);
}
";

const VIEWPORT_SHADER: &str = r"
struct Uniforms {
    model_view_projection: mat4x4<f32>,
    model: mat4x4<f32>,
    color: vec4<f32>,
    normal_matrix: mat4x4<f32>,
    lighting: vec4<f32>,
    effect: vec4<f32>,
    edge: vec4<f32>,
    probe_position: array<vec4<f32>,4>,
    probe_dimensions: array<vec4<f32>,4>,
    probe_options: array<vec4<f32>,4>,
    probe_inverse: array<mat4x4<f32>,4>,
    surface_effect: vec4<f32>,
    surface_uv: vec4<f32>,
    effect_direction:vec4<f32>,effect_options:vec4<f32>,effect_color:vec4<f32>,effect_misc:vec4<f32>,wind:vec4<f32>,highlight:vec4<f32>,
};
struct Reflector { a:vec4<f32>, b:vec4<f32>, c:vec4<f32>, color:vec4<f32> };
struct FrameLighting {
    lights: array<Light, 32>,
    ambient: vec4<f32>,
    sun: vec4<f32>,
    sun_direction: vec4<f32>,
    haze: vec4<f32>,
    camera: vec4<f32>,
    sky: vec4<f32>,medium:vec4<f32>,panorama:array<vec4<f32>,512>,ray_count:vec4<f32>,reflectors:array<Reflector,88>,
};
struct Light {
    position_kind: vec4<f32>,
    direction_range: vec4<f32>,
    color_intensity: vec4<f32>,
    cone: vec4<f32>,
};
@group(0) @binding(0) var<uniform> uniforms: Uniforms;
@group(0) @binding(1) var<uniform> frame_lighting: FrameLighting;
struct Surface { uv: vec4<f32>, strength: vec4<f32>, mask: vec4<u32>,base_color:vec4<f32>,emissive_color:vec4<f32>,factors:vec4<f32>,overlay_uv:vec4<f32>,overlay_color:vec4<f32> };
@group(1) @binding(0) var maps: texture_2d_array<f32>;
@group(1) @binding(1) var map_sampler: sampler;
@group(1) @binding(2) var<uniform> surface: Surface;
@group(1) @binding(3) var effect_maps:texture_2d_array<f32>;
@group(1) @binding(4) var image_texture: texture_2d<f32>;
@group(2) @binding(0) var probe_map0:texture_2d<f32>;
@group(2) @binding(1) var probe_map1:texture_2d<f32>;
@group(2) @binding(2) var probe_map2:texture_2d<f32>;
@group(2) @binding(3) var probe_map3:texture_2d<f32>;
@group(2) @binding(4) var probe_sampler:sampler;
fn environment_probe(index:u32,uv:vec2<f32>,lod:f32)->vec3<f32>{switch index{case 0u:{return textureSampleLevel(probe_map0,probe_sampler,uv,lod).rgb;}case 1u:{return textureSampleLevel(probe_map1,probe_sampler,uv,lod).rgb;}case 2u:{return textureSampleLevel(probe_map2,probe_sampler,uv,lod).rgb;}default:{return textureSampleLevel(probe_map3,probe_sampler,uv,lod).rgb;}}}
fn has_map(layer: u32) -> bool { return (surface.mask.x & (1u << layer)) != 0u; }
fn sample_map(layer: u32, uv: vec2<f32>, fallback: vec4<f32>) -> vec4<f32> {
    if !has_map(layer) { return fallback; }
    return textureSampleLevel(maps, map_sampler, uv, i32(layer), 0.0);
}
// Sample at world-space derivatives so steep faces get the same mip footprint
// on both sides of a chunk edge. Ignore projections with negligible weight.
fn terrain_color(position:vec3<f32>, normal:vec3<f32>, dx:vec3<f32>, dy:vec3<f32>) -> vec4<f32> {
    let w = pow(abs(normal),vec3<f32>(4.0));
    let scale = surface.uv.xy;
    let offset = surface.uv.zw;
    var result=vec4<f32>(0.);
    if w.x>0.001 {
        result+=w.x*textureSampleGrad(maps,map_sampler,position.zy*scale+offset,0,dx.zy*scale,dy.zy*scale);
    }
    if w.y>0.001 {
        result+=w.y*textureSampleGrad(maps,map_sampler,position.xz*scale+offset,0,dx.xz*scale,dy.xz*scale);
    }
    if w.z>0.001 {
        result+=w.z*textureSampleGrad(maps,map_sampler,position.xy*scale+offset,0,dx.xy*scale,dy.xy*scale);
    }
    return result/(w.x+w.y+w.z);
}
fn effect_texcoord(animated:vec2<f32>,base:vec2<f32>)->vec2<f32>{let mask=select(1.,textureSampleLevel(effect_maps,map_sampler,base,1,0.).r,uniforms.effect_options.y>0.5);var uv=animated;if uniforms.effect_misc.x<0.5{uv=mix(base,animated,mask);}if uniforms.effect_options.z>0.5{uv+=(textureSampleLevel(effect_maps,map_sampler,uv+vec2<f32>(uniforms.effect_misc.y),2,0.).rg*2.-vec2<f32>(1.))*uniforms.effect_options.w*mask;}return uv;}
struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};
struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) world_position: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) local_position:vec3<f32>,
    @location(4) overlay_uv: vec2<f32>,
};
@vertex fn vs_main(input: VertexInput) -> VertexOutput {
    var output: VertexOutput;
    let sine=sin(uniforms.surface_effect.x);let cosine=cos(uniforms.surface_effect.x);
    // Water carries phase and depth in UV. Project vertical cell faces along their height.
    var texcoord = input.uv;
    if surface.mask.y == 20u {
        texcoord = input.position.xz;
        if input.normal.y == 0. {
            texcoord = select(input.position.xy, input.position.zy, abs(input.normal.x) > 0.5);
        }
        texcoord.x += max(input.uv.x, 0.);
    }
    let uv = texcoord - vec2<f32>(0.5);
    output.uv = vec2<f32>(uv.x*cosine-uv.y*sine,uv.x*sine+uv.y*cosine)+vec2<f32>(0.5);
    output.uv = (output.uv * surface.uv.xy + surface.uv.zw) * uniforms.surface_uv.xy + uniforms.surface_uv.zw;
    let base_uv=texcoord*surface.uv.xy+surface.uv.zw;output.local_position=vec3<f32>(base_uv,0.);let geometry_uv=effect_texcoord(output.uv,base_uv);
    output.overlay_uv = select(input.uv * surface.overlay_uv.xy + surface.overlay_uv.zw,input.uv,surface.mask.y==20u);
    var position = input.position+uniforms.wind.xyz*input.position.y*input.position.y;
    if uniforms.lighting.y < 0.5 && has_map(5u) {
        position += input.normal * (sample_map(5u, geometry_uv, vec4<f32>(0.5)).r - 0.5) * surface.strength.x;
    }
    output.position = uniforms.model_view_projection * vec4<f32>(position, 1.0);
    output.normal = normalize((uniforms.normal_matrix * vec4<f32>(input.normal, 0.0)).xyz);
    output.world_position = (uniforms.model * vec4<f32>(position, 1.0)).xyz;
    return output;
}
fn srgb_to_linear(color:vec3<f32>)->vec3<f32>{return select(pow((color+vec3<f32>(0.055))/1.055,vec3<f32>(2.4)),color/12.92,color<=vec3<f32>(0.04045));}
fn display_radiance(color:vec3<f32>)->vec3<f32>{let linear=srgb_to_linear(clamp(color,vec3<f32>(0.),vec3<f32>(0.999)));return linear/max(vec3<f32>(1.)-linear,vec3<f32>(0.00001));}
fn probe(axis:vec3<f32>,spread:f32)->vec3<f32>{
    let tangent=normalize(cross(axis,select(vec3<f32>(0,1,0),vec3<f32>(1,0,0),abs(axis.y)>0.95)));
    let bitangent=cross(axis,tangent);
    var sum=vec3<f32>(0.0);
    for(var i=0;i<12;i++){
        let a=f32(i)*2.399963;
        let r=sqrt((f32(i)+0.5)/12.0)*spread;
        let d=axis*sqrt(1.0-r*r)+r*(cos(a)*tangent+sin(a)*bitangent);
        let uv=vec2<f32>(fract(atan2(d.z,d.x)/6.2831853+0.5+frame_lighting.medium.x),acos(clamp(d.y,-1.0,1.0))/3.1415927);
        let cell=min(vec2<u32>(uv*vec2<f32>(32.,16.)),vec2<u32>(31,15));
        sum+=frame_lighting.panorama[cell.y*32u+cell.x].rgb;
    }
    return sum*(frame_lighting.medium.z/12.);
}
// Single reflection bounce. Moller-Trumbore triangles and slab tests for large meshes.
fn water_ray(origin:vec3<f32>,ray:vec3<f32>)->vec4<f32>{
    var closest=200.;
    var hit=vec4<f32>(0.);
    for(var i=0u;i<u32(frame_lighting.ray_count.x);i++){
        let obj=frame_lighting.reflectors[i];
        let a=obj.a.xyz;
        let b=obj.b.xyz;
        var distance=0.;
        var normal=vec3<f32>(0.);
        if obj.a.w>0.5 {
            let inv=1./select(ray,vec3<f32>(0.000001),abs(ray)<vec3<f32>(0.000001));
            let first=(a-origin)*inv;
            let last=(b-origin)*inv;
            let near=min(first,last);
            let far=max(first,last);
            distance=max(near.x,max(near.y,near.z));
            if distance>min(far.x,min(far.y,far.z)){continue;}
            normal=-sign(ray)*select(vec3<f32>(0),vec3<f32>(1),near==vec3<f32>(distance));
        }else{
            let ab=b-a;
            let ac=obj.c.xyz-a;
            let p=cross(ray,ac);
            let det=dot(ab,p);
            if abs(det)<0.000001{continue;}
            let d=origin-a;
            let u=dot(d,p)/det;
            let q=cross(d,ab);
            let v=dot(ray,q)/det;
            if u<0. || v<0. || u+v>1.{continue;}
            distance=dot(ac,q)/det;
            normal=normalize(cross(ab,ac))*sign(det);
        }
        if distance>0.005 && distance<closest {
            closest=distance;
            let sun=frame_lighting.sun.rgb*frame_lighting.sun.w*max(dot(normal,frame_lighting.sun_direction.xyz),0.);
            let ambient=frame_lighting.ambient.rgb*frame_lighting.ambient.w;
            hit=vec4<f32>(obj.color.rgb*(ambient+sun),obj.color.a);
        }
    }
    return hit;
}
fn volume(ray:vec3<f32>,distance:f32)->vec3<f32>{
    let density=frame_lighting.medium.y;
    let step=min(distance,200.0)/16.0;
    var sum=vec3<f32>(0);
    for(var s=0;s<16;s++){
        let t=(f32(s)+0.5)*step;
        let p=frame_lighting.camera.xyz+ray*t;
        var energy=sample_shadow(32u,p,1.)*frame_lighting.sun.rgb*frame_lighting.sun.w*(0.25+pow(max(dot(ray,frame_lighting.sun_direction.xyz),0.0),8.0));
        for(var i=0u;i<u32(uniforms.lighting.x);i++){
            let l=frame_lighting.lights[i];
            var gain=1.0;
            if l.position_kind.w>0.5 {
                let delta=p-l.position_kind.xyz;
                let d=max(length(delta),0.1);
                gain=pow(max(1.0-d/l.direction_range.w,0.0),2.0)/(d*d);
                if l.position_kind.w>1.5 {gain*=smoothstep(l.cone.x,l.cone.y,dot(delta/d,l.direction_range.xyz));}
            }
            energy+=sample_shadow(i,p,1.)*gain*l.color_intensity.rgb*l.color_intensity.w;
        }
        sum+=energy*exp(-density*t)*density*step;
    }
    return sum;
}
fn roughness(uv:vec2<f32>)->f32 {return clamp(sample_map(2u,uv,vec4<f32>(1.)).r*surface.strength.z,0.04,1.);}
fn metalness(uv:vec2<f32>)->f32 {return clamp(sample_map(3u,uv,vec4<f32>(1.)).r*surface.strength.w,0.,1.);}
fn linear_to_srgb(color: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(color, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055), color * 12.92, color <= vec3<f32>(0.0031308));
}
// Derivative tangent frame supports authored UVs, mirrored islands and meshes without tangents.
fn mapped_normal(uv: vec2<f32>, normal: vec3<f32>, position: vec3<f32>, layer: u32) -> vec3<f32> {
    let p1 = dpdx(position); let p2 = dpdy(position);
    let t1 = dpdx(uv); let t2 = dpdy(uv);
    let determinant = t1.x * t2.y - t1.y * t2.x;
    let tangent = (p1 * t2.y - p2 * t1.y) * sign(determinant);
    let bitangent = (-p1 * t2.x + p2 * t1.x) * sign(determinant);
    let scale = max(max(dot(tangent, tangent), dot(bitangent, bitangent)), 0.000001);
    var detail = sample_map(layer, uv, vec4<f32>(0.5, 0.5, 1.0, 1.0)).xyz * 2.0 - 1.0;
    detail=vec3<f32>(detail.xy*surface.factors.y,detail.z);
    return normalize(tangent * inverseSqrt(scale) * detail.x + bitangent * inverseSqrt(scale) * detail.y + normal * detail.z);
}
fn fresnel(f0: vec3<f32>, cosine: f32) -> vec3<f32> {
    return f0 + (vec3<f32>(1.0) - f0) * pow(clamp(1.0 - cosine, 0.0, 1.0), 5.0);
}
fn brdf(n: vec3<f32>, coat_n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, uv: vec2<f32>, base: vec3<f32>) -> vec3<f32> {
    let h = normalize(v + l + vec3<f32>(0.000001));
    let nv = max(dot(n, v), 0.001); let nl = max(dot(n, l), 0.0); let nh = max(dot(n, h), 0.0);
    let rough = select(roughness(uv),uniforms.edge.z,uniforms.effect.z>0.5);
    let metallic = select(metalness(uv),uniforms.edge.w,uniforms.effect.z>0.5);
    let specular = max(sample_map(14u, uv, vec4<f32>(1.0)).r, 0.0);
    let spec_color = sample_map(15u, uv, vec4<f32>(1.0)).rgb;
    let f0 = mix(0.04 * specular * spec_color, base, metallic);
    let f = fresnel(mix(f0,vec3<f32>(1.),uniforms.lighting.w), max(dot(h, v), 0.0));
    let anisotropy_map = sample_map(16u, uv, vec4<f32>(1.0, 0.5, 0.0, 1.0));
    let anisotropy = clamp(anisotropy_map.b, 0.0, 0.95);
    // Red/green encode a tangent-space direction; blue encodes strength.
    let direction = anisotropy_map.rg * 2.0 - 1.0;
    let axis = normalize(select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(n.y) > 0.9));
    let tangent = normalize(cross(axis, n)); let bitangent = cross(n, tangent);
    let along = tangent * direction.x + bitangent * direction.y;
    let stretched = max(0.04, rough * (1.0 - anisotropy * abs(dot(h, along))));
    let a2 = pow(stretched, 4.0);
    let denom = nh * nh * (a2 - 1.0) + 1.0;
    let distribution = a2 / max(3.14159265 * denom * denom, 0.000001);
    let k = (rough + 1.0) * (rough + 1.0) / 8.0;
    let geometry = nv / (nv * (1.0-k)+k) * nl / max(nl * (1.0-k)+k, 0.001);
    let transmission = clamp(sample_map(10u, uv, vec4<f32>(0.0)).r, 0.0, 1.0);
    let thickness = max(sample_map(11u, uv, vec4<f32>(0.0)).r, 0.0);
    var result = ((vec3<f32>(1.0)-f) * (1.0-metallic) * (1.0-transmission) * base / 3.14159265
        + distribution * geometry * f / max(4.0 * nv * nl, 0.001)) * nl;
    // Thin-surface transmitted light with Beer-Lambert absorption.
    result += base * exp(-thickness * (vec3<f32>(1.0)-base)) * transmission * (1.0-metallic) * max(dot(-n,l),0.0);
    let sheen = sample_map(12u, uv, vec4<f32>(0.0)).rgb;
    let sheen_rough = clamp(sample_map(13u, uv, vec4<f32>(0.5)).r, 0.04, 1.0);
    result += sheen * pow(1.0-max(dot(h,v),0.0), mix(10.0,2.0,sheen_rough)) * nl;
    let coat = clamp(sample_map(7u, uv, vec4<f32>(0.0)).r,0.0,1.0);
    let coat_rough = clamp(sample_map(8u, uv, vec4<f32>(0.1)).r,0.04,1.0);
    let coat_nh = max(dot(coat_n,h),0.0); let coat_a2 = pow(coat_rough,4.0);
    let coat_d = coat_nh*coat_nh*(coat_a2-1.0)+1.0;
    let coat_f = fresnel(vec3<f32>(0.04),max(dot(h,v),0.0));
    result *= vec3<f32>(1.0)-coat*coat_f;
    result += coat * coat_f * coat_a2 / max(3.14159265*coat_d*coat_d*4.0*nv,0.001) * max(dot(coat_n,l),0.0);
    return result;
}
fn dissolve_order(input:VertexOutput)->f32{var order=fract(sin(dot(floor(input.world_position*max(uniforms.surface_effect.y,1.)),vec3<f32>(12.9898,78.233,37.719)))*43758.5453);if uniforms.effect_options.x>0.5{order=textureSampleLevel(effect_maps,map_sampler,input.uv*uniforms.surface_effect.y,0,0.).r;}if dot(uniforms.effect_direction.xyz,uniforms.effect_direction.xyz)>0.{order=clamp(dot(input.world_position,uniforms.effect_direction.xyz)+uniforms.effect_direction.w,0.,1.);}if uniforms.effect_options.y>0.5{order=textureSampleLevel(effect_maps,map_sampler,input.local_position.xy,1,0.).r;}return order;}
fn surface_discard(input:VertexOutput){if uniforms.effect_misc.x>0.5&&uniforms.effect.x>0.&&dissolve_order(input)<uniforms.effect.x{discard;}let mask=select(1.,textureSampleLevel(effect_maps,map_sampler,input.local_position.xy,1,0.).r,uniforms.effect_options.y>0.5);let alpha=uniforms.color.a*surface.base_color.a*sample_map(0u,input.uv,vec4<f32>(1.)).a*mix(1.,uniforms.effect_color.a,mask);if alpha<=0.001||(surface.factors.w>=0.&&alpha<surface.factors.w){discard;}}
@fragment fn fs_shadow_encodedDepth(raw:VertexOutput)->@location(0) vec4<f32>{var input=raw;input.uv=effect_texcoord(raw.uv,raw.local_position.xy);surface_discard(input);let encoded=u32(clamp(input.position.z,0.,1.)*16777215.);return vec4<f32>(f32(encoded&255u),f32((encoded>>8u)&255u),f32((encoded>>16u)&255u),255.)/255.;}
@fragment fn fs_main(raw: VertexOutput, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    var input=raw;input.uv=effect_texcoord(raw.uv,raw.local_position.xy);surface_discard(input);let dissolve_noise=dissolve_order(input);
    let geometric = normalize(input.normal);
    let face_direction = select(-1.0, 1.0, front_facing);
    var n = mapped_normal(input.uv, geometric, input.world_position, 1u) * face_direction;
    let base_sample = sample_map(0u, input.uv, vec4<f32>(1.0));
    if surface.mask.y==0u && has_map(0u) && uniforms.effect.z<0.5 {
        // Both custom images and generated patterns supply relief.
        let step=1./vec2<f32>(textureDimensions(maps));
        let h=base_sample.rgb;
        let dhx=sample_map(0u,input.uv+vec2<f32>(step.x,0),vec4<f32>(0)).rgb-h;
        let dhy=sample_map(0u,input.uv+vec2<f32>(0,step.y),vec4<f32>(0)).rgb-h;
        let tangent=normalize(cross(n,select(vec3<f32>(0,1,0),vec3<f32>(1,0,0),abs(n.y)>0.95)));
        let weights=vec3<f32>(0.2126,0.7152,0.0722);
        n=normalize(n-(tangent*dot(weights,dhx)+cross(n,tangent)*dot(weights,dhy))*surface.factors.y);
    }
    // Negative phase marks still editor water. Keep authored normal maps in both modes.
    if surface.mask.y==20u && input.overlay_uv.x >= 0. {
        let p=input.uv;
        let ripple=vec2<f32>(sin(13.0*p.x+4.0*p.y)+sin(21.0*p.y-7.0*p.x),cos(17.0*p.y+8.0*p.x));
        n=normalize(n+vec3<f32>(ripple.x,0,ripple.y)*0.045);
    }
    let coat_n = mapped_normal(input.uv, geometric, input.world_position, 9u) * face_direction;
    if uniforms.lighting.y > 0.5 { return vec4<f32>(display_radiance(uniforms.color.rgb),uniforms.color.a); }
    // Only generated patterns modulate object color. Imported RGB stays relief-only.
    var color = uniforms.color;
    let terrain_dx=dpdx(input.world_position);
    let terrain_dy=dpdy(input.world_position);
    if surface.mask.y>0u && surface.mask.y!=20u && surface.factors.z>0.5 && has_map(0u) {
        color*=surface.base_color * terrain_color(input.world_position,geometric,terrain_dx,terrain_dy);
    } else if surface.mask.y>0u || uniforms.effect.z>0.5 {
        color*=surface.base_color * base_sample;
    } else if surface.mask.z != 0u {
        color *= base_sample;
    }
    if surface.overlay_color.a > 0.0 {
        let overlay = textureSampleLevel(image_texture, map_sampler, input.overlay_uv, 0.0);
        let opacity = surface.overlay_color.a;
        color = vec4<f32>(
            color.rgb * (1.0 - overlay.a * opacity) + overlay.rgb * surface.overlay_color.rgb * opacity,
            color.a,
        );
    }
    let influence=select(1.,textureSampleLevel(effect_maps,map_sampler,input.local_position.xy,1,0.).r,uniforms.effect_options.y>0.5);color*=mix(vec4<f32>(1.),uniforms.effect_color,influence);
    if uniforms.effect.z > 0.5 {let edge=min(min(input.uv.x,1.-input.uv.x),min(input.uv.y,1.-input.uv.y));color.a*=smoothstep(0.,max(uniforms.effect.y,0.001),edge);color.a*=smoothstep(uniforms.effect_misc.y,min(1.,uniforms.effect_misc.y+0.1),dot(geometric * face_direction,normalize(uniforms.effect_direction.xyz+vec3<f32>(0.000001))));}
    let v = normalize(frame_lighting.camera.xyz-input.world_position+vec3<f32>(0.000001));
    if surface.mask.y==20u {
        let cosine=clamp(dot(n,v),0.,1.);
        let reflection=0.02+0.98*pow(1.-cosine,5.);
        let optical_depth=input.overlay_uv.y/max(cosine,0.25);
        color.a=surface.base_color.a*base_sample.a*(1.-(1.-reflection)*exp(-0.9*optical_depth));
        color=vec4<f32>(color.rgb*exp(-vec3<f32>(0.34,0.12,0.06)*optical_depth),color.a);
    }
    let ao = mix(1.,clamp(sample_map(4u,input.uv,vec4<f32>(1.0)).r,0.0,1.0),surface.factors.x);
    let strength = uniforms.lighting.w;
    let ambient = frame_lighting.ambient.rgb * frame_lighting.ambient.w;
    var radiance = color.rgb * ambient * ao * (1. - strength);
    // Keep the legacy diffuse response continuous at the slider's zero endpoint.
    let pbr_weight = select(strength, 1., surface.mask.w != 0u || surface.factors.z>0.5 || uniforms.effect.z>0.5);
    if frame_lighting.medium.z>0. {
        let rough=roughness(input.uv);
        let metal=metalness(input.uv);
        let f=fresnel(mix(vec3<f32>(0.04),color.rgb,metal),max(dot(n,v),0.0));
        let diffuse=probe(n,1.0)*color.rgb*(1.0-metal)*(vec3<f32>(1.0)-f);
        radiance+=ao*(diffuse+probe(reflect(-v,n),rough*rough)*f);
    }
    var sun_response = color.rgb * max(dot(n,frame_lighting.sun_direction.xyz),0.0);
    if pbr_weight > 0. { sun_response = mix(sun_response,brdf(n,coat_n,v,frame_lighting.sun_direction.xyz,input.uv,color.rgb),pbr_weight); }
    radiance += frame_lighting.sun.rgb * frame_lighting.sun.w * sun_response * select(1.,sample_shadow(32u,input.world_position,dot(n,frame_lighting.sun_direction.xyz)),uniforms.lighting.z>0.5);
    for (var i = 0u; i < u32(uniforms.lighting.x); i += 1u) {
        let light = frame_lighting.lights[i];
        var direction = -light.direction_range.xyz;
        var attenuation = 1.0;
        if light.position_kind.w > 0.5 {
            let offset = light.position_kind.xyz-input.world_position;
            let distance = length(offset);
            direction = offset/max(distance,0.0001);
            let relative_distance = distance/max(light.direction_range.w,0.0001);
            let cutoff = max(1.0-pow(relative_distance,4.0),0.0);
            attenuation = cutoff*cutoff/max(dot(offset,offset),0.01);
            if light.position_kind.w > 1.5 {
                attenuation *= smoothstep(light.cone.x,light.cone.y,dot(-direction,light.direction_range.xyz));
            }
        }
        if attenuation <= 0. {continue;}
        var response = color.rgb * max(dot(n,direction),0.0);
        if pbr_weight > 0. { response = mix(response,brdf(n,coat_n,v,direction,input.uv,color.rgb),pbr_weight); }
        radiance += light.color_intensity.rgb*light.color_intensity.w*attenuation*response*select(1.,sample_shadow(i,input.world_position,dot(n,direction)),uniforms.lighting.z>0.5);
    }
    let heat=uniforms.wind.w;
    let hot_uv=input.uv+vec2<f32>(sin(input.world_position.z*17.+heat),cos(input.world_position.x*21.+heat))*heat*0.002;
    radiance += (1.+0.35*heat)*sample_map(6u,hot_uv,vec4<f32>(select(0.,1.,surface.factors.z>0.5))).rgb*surface.emissive_color.rgb*surface.strength.y;
    radiance += color.rgb * uniforms.effect.w * influence;
    if uniforms.effect.x > 0.0 && dissolve_noise < uniforms.effect.x + uniforms.effect.y { radiance += uniforms.edge.rgb * uniforms.edge.w; }
    var probe_weight = 0.;
    for(var index=0u;index<4u;index+=1u){
        let probe=uniforms.probe_position[index];if probe.w<=0. {continue;}
        let reflected=reflect(-v,n);var direction=reflected;
        if uniforms.probe_options[index].x>0.5 {
            let half=max(uniforms.probe_dimensions[index].xyz*0.5,vec3<f32>(0.001));
            let origin=(uniforms.probe_inverse[index]*vec4<f32>(input.world_position,1.)).xyz;
            let ray=(uniforms.probe_inverse[index]*vec4<f32>(reflected,0.)).xyz;
            let safe=select(vec3<f32>(0.00001),ray,abs(ray)>vec3<f32>(0.00001));
            let box=max((half-origin)/safe,(-half-origin)/safe);var distance=min(min(box.x,box.y),box.z);
            let shape=uniforms.probe_options[index].y;
            if shape>0.5 && shape<1.5 {let o=origin/half;let d=ray/half;let a=dot(d,d);let b=dot(o,d);let c=dot(o,o)-1.;distance=(-b+sqrt(max(b*b-a*c,0.)))/max(a,0.00001);}
            if shape>1.5 && shape<2.5 {let o=origin/half;let d=ray/half;let a=dot(d.xz,d.xz);let b=dot(o.xz,d.xz);let c=dot(o.xz,o.xz)-1.;let cylinder=(-b+sqrt(max(b*b-a*c,0.)))/max(a,0.00001);distance=min(cylinder,box.y);}
            direction=normalize(input.world_position+reflected*max(distance,0.)-probe.xyz);
        }
        let uv=vec2<f32>(atan2(direction.z,direction.x)/6.2831853+0.5,acos(clamp(direction.y,-1.,1.))/3.14159265);
        let reflection=environment_probe(index,uv,roughness(input.uv)*max(uniforms.probe_dimensions[index].w-1.,0.));
        let f0 = mix(vec3<f32>(0.04),color.rgb,metalness(input.uv));
        radiance += reflection*fresnel(mix(f0,vec3<f32>(1.),strength),max(dot(n,v),0.))*probe.w;
        probe_weight += probe.w;
    }
    if strength > 0. && probe_weight < 1. {
        let ray = reflect(-v,n);
        let rough = roughness(input.uv);
        let gloss = 1. - rough*rough;
        // At grazing angles water reflects the sky. Near the normal most light
        // passes through, with a dielectric reflectance of about two percent.
        let water_f=0.02+0.98*pow(1.-clamp(dot(n,v),0.,1.),5.);
        let sky = mix(ambient,frame_lighting.sky.rgb,smoothstep(-0.25,0.7,ray.y));
        if surface.mask.y==20u {
            if frame_lighting.medium.z<=0. {
                radiance+=frame_lighting.sky.rgb*water_f*(1.-probe_weight)*ao;
            }
        }else{
            radiance += mix(ambient,sky,gloss)*strength*(1.-probe_weight)*ao;
        }
    }
    if surface.mask.y==20u && frame_lighting.ray_count.x>0. {
        let ray=reflect(-v,n);
        let hit=water_ray(input.world_position+n*0.01,ray);
        let fresnel_water=0.02+0.98*pow(1.-clamp(dot(n,v),0.,1.),5.);
        radiance=mix(radiance,hit.rgb,hit.a*fresnel_water);
    }
    let distance = max(length(input.world_position-frame_lighting.camera.xyz)-frame_lighting.camera.w,0.0);
    let haze = 1.0-exp(-frame_lighting.haze.w*distance);
    let fog_color=frame_lighting.haze.rgb/max(vec3<f32>(1.)-min(frame_lighting.haze.rgb,vec3<f32>(0.999)),vec3<f32>(0.00001));
    if frame_lighting.medium.y>0.0 {
        let path=length(input.world_position-frame_lighting.camera.xyz);
        radiance=radiance*exp(-path*frame_lighting.medium.y)+volume(-v,path);
    }
    let shaded = mix(radiance,fog_color,haze);
    if uniforms.highlight.a > 0.0 {
        let display = linear_to_srgb(max(shaded, vec3<f32>(0.0)) / (vec3<f32>(1.0) + max(shaded, vec3<f32>(0.0))));
        let surface_tint = mix(display, uniforms.highlight.rgb, uniforms.highlight.a);
        return vec4<f32>(display_radiance(surface_tint),color.a);
    }
    return vec4<f32>(shaded,color.a);
}
struct ShadowData {
    matrices: array<mat4x4<f32>,8>,
    parameters: array<vec4<f32>,8>,
    count_size: vec4<f32>,
};
@group(3) @binding(0) var shadow_depth: texture_2d_array<f32>;
@group(3) @binding(1) var<uniform> shadow_data: ShadowData;
fn sample_shadow(light_index:u32,position:vec3<f32>,normal_light:f32)->f32 {
    var visibility=1.;
    let size=i32(shadow_data.count_size.y);
    for(var face=0u;face<u32(shadow_data.count_size.x);face+=1u){
        let settings=shadow_data.parameters[face];
        if u32(settings.x)!=light_index {continue;}
        let clip=shadow_data.matrices[face]*vec4<f32>(position,1.);
        if clip.w<=0. {continue;}
        let projected=clip.xyz/clip.w;
        let uv=vec2<f32>(projected.x*0.5+0.5,0.5-projected.y*0.5);
        if projected.z<0.||projected.z>1.||any(uv<vec2<f32>(0.))||any(uv>vec2<f32>(1.)){continue;}
        // Subpixel tent filter keeps visibility continuous across texel boundaries.
        let texel=uv*f32(size)-vec2<f32>(0.5);
        let pixel=vec2<i32>(floor(texel+vec2<f32>(0.5)));
        let offset=texel-vec2<f32>(pixel);
        let bias=settings.z*(1.+2.*(1.-clamp(normal_light,0.,1.)));
        var lit=0.;
        for(var y=-1;y<=1;y+=1){for(var x=-1;x<=1;x+=1){
            let point=clamp(pixel+vec2<i32>(x,y),vec2<i32>(0),vec2<i32>(size-1));
            let encoded=textureLoad(shadow_depth,point,i32(face),0).rgb;
            let depth=dot(encoded,vec3<f32>(255.,65280.,16711680.))/16777215.;
            let delta=abs(vec2<f32>(f32(x),f32(y))-offset);
            let weight=1.5-delta;
            lit+=select(0.,weight.x*weight.y,projected.z-bias<=depth);
        }}
        visibility=min(visibility,lit/((2.5-abs(offset.x))*(2.5-abs(offset.y))));
    }
    return visibility;
}

";

/// A backend request. `Auto` tries platform-preferred candidates in explicit order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendRequest {
    /// Windows: discrete Vulkan first, then DX12, Vulkan, GL; Linux: Vulkan, GL; macOS: Metal.
    Auto,
    /// Direct3D 12 only.
    Direct3D12,
    /// Vulkan only.
    Vulkan,
    /// Metal only.
    Metal,
    /// GL/GLES compatibility only.
    OpenGl,
}

impl BackendRequest {
    fn candidates(self) -> Vec<(RendererBackend, wgpu::Backends, bool)> {
        match self {
            Self::Direct3D12 => vec![(RendererBackend::Direct3D12, wgpu::Backends::DX12, false)],
            Self::Vulkan => vec![(RendererBackend::Vulkan, wgpu::Backends::VULKAN, false)],
            Self::Metal => vec![(RendererBackend::Metal, wgpu::Backends::METAL, false)],
            Self::OpenGl => vec![(RendererBackend::OpenGl, wgpu::Backends::GL, false)],
            Self::Auto if cfg!(target_os = "windows") => vec![
                (RendererBackend::Vulkan, wgpu::Backends::VULKAN, true),
                (RendererBackend::Direct3D12, wgpu::Backends::DX12, false),
                (RendererBackend::Vulkan, wgpu::Backends::VULKAN, false),
                (RendererBackend::OpenGl, wgpu::Backends::GL, false),
            ],
            Self::Auto if cfg!(target_os = "macos") => {
                vec![(RendererBackend::Metal, wgpu::Backends::METAL, false)]
            }
            Self::Auto => vec![
                (RendererBackend::Vulkan, wgpu::Backends::VULKAN, false),
                (RendererBackend::OpenGl, wgpu::Backends::GL, false),
            ],
        }
    }
}

/// Try every dedicated Vulkan adapter before returning to the normal backend order.
/// Surface compatibility and device creation must succeed before an adapter is selected.
async fn initialize_adapter(
    instance: &wgpu::Instance,
    surface: Option<&wgpu::Surface<'_>>,
    discrete_only: bool,
    label: &str,
) -> Result<(wgpu::Adapter, wgpu::Device, wgpu::Queue), String> {
    let adapters = if discrete_only {
        instance
            .enumerate_adapters(wgpu::Backends::VULKAN)
            .await
            .into_iter()
            .filter(|adapter| {
                adapter.get_info().device_type == wgpu::DeviceType::DiscreteGpu
                    && surface.is_none_or(|surface| adapter.is_surface_supported(surface))
            })
            .collect::<Vec<_>>()
    } else {
        vec![
            instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::HighPerformance,
                    force_fallback_adapter: false,
                    compatible_surface: surface,
                    apply_limit_buckets: true,
                })
                .await
                .map_err(|error| error.to_string())?,
        ]
    };
    let mut failures = Vec::new();
    for adapter in adapters {
        match adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some(label),
                required_features: wgpu::Features::empty(),
                required_limits: if cfg!(target_os = "emscripten") {
                    wgpu::Limits::downlevel_webgl2_defaults()
                } else {
                    wgpu::Limits::downlevel_defaults()
                }
                .using_resolution(adapter.limits()),
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                memory_hints: wgpu::MemoryHints::Performance,
                trace: wgpu::Trace::Off,
            })
            .await
        {
            Ok((device, queue)) => return Ok((adapter, device, queue)),
            Err(error) => failures.push(format!("{}: {error}", adapter.get_info().name)),
        }
    }
    if failures.is_empty() {
        Err("no compatible dedicated Vulkan GPU".to_owned())
    } else {
        Err(failures.join("; "))
    }
}

/// Backend-independent adapter details for diagnostics and qualification records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterDiagnostics {
    /// Selected Rustic backend family.
    pub backend: RendererBackend,
    /// Driver-supplied adapter name.
    pub adapter_name: String,
    /// Driver name.
    pub driver: String,
    /// Driver information/version string.
    pub driver_info: String,
    /// Device/vendor identifiers where available.
    pub vendor: u32,
    /// Device identifier where available.
    pub device: u32,
}

/// Vertex data accepted by the initial mesh renderer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshVertex {
    /// Object-space position.
    pub position: [f32; 3],
    /// Normalized texture coordinates.
    pub uv: [f32; 2],
}

/// CPU-side immutable mesh fixture consumed by the wgpu adapter.
#[derive(Debug, Clone, PartialEq)]
pub struct TexturedMesh {
    /// Vertex stream.
    pub vertices: Vec<MeshVertex>,
    /// Triangle-list indices.
    pub indices: Vec<u32>,
    /// RGBA8 texture bytes.
    pub texture_rgba8: Vec<u8>,
    /// Texture width.
    pub texture_width: u32,
    /// Texture height.
    pub texture_height: u32,
    /// Column-major camera * model matrix.
    pub model_view_projection: [f32; 16],
}

/// Backend-independent vertex accepted by the persistent editor viewport.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportVertex {
    pub uv: [f32; 2],
    pub position: [f32; 3],
    pub normal: [f32; 3],
}

/// Local-space buffers shared by instances and renderer passes.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewportGeometry {
    vertices: Vec<ViewportVertex>,
    indices: Vec<u32>,
}

impl ViewportGeometry {
    pub fn new(vertices: Vec<ViewportVertex>, indices: Vec<u32>) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self { vertices, indices })
    }
}

/// One immutable scene instance. Stable keys allow GPU resource reuse across frames.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewportMesh {
    /// Disable back-face culling for this instance.
    pub double_sided: bool,
    pub reflection: f32,
    pub textures: engine_world::SurfaceTextures,
    pub instance_key: u64,
    pub mesh_key: u64,
    pub geometry: std::sync::Arc<ViewportGeometry>,
    pub model: [f32; 16],
    pub color: [f32; 4],
    pub selected: bool,
    pub highlight: Option<engine_world::Highlight>,
}

impl ViewportMesh {
    fn fill(&self) -> [f32; 4] {
        self.highlight
            .filter(|highlight| highlight.fill_enabled && !highlight.always_on_top)
            .map_or([0.0; 4], |highlight| {
                let [r, g, b] = highlight.fill_color;
                [r, g, b, 1.0 - highlight.fill_transparency]
            })
    }
}

/// An editor-only colored line list, used for selection trajectories and volumes.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewportGuide {
    pub key: u64,
    pub vertices: Vec<[f32; 3]>,
    pub color: [f32; 4],
}

/// Complete editor viewport frame input without backend implementation types.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewportScene {
    /// Draw the built-in daylight sky when custom environment settings are disabled.
    pub default_sky: bool,
    pub environment: engine_world::SceneEnvironment,
    pub camera_position: [f32; 3],
    pub view_projection: [f32; 16],
    pub meshes: Vec<ViewportMesh>,
    pub lights: Vec<engine_world::RenderLight>,
    /// Editor-only guides. Each consecutive pair of vertices forms one line.
    pub guides: Vec<ViewportGuide>,
    /// Line-list positions, normally the XZ authoring grid.
    pub grid_vertices: Vec<[f32; 3]>,
    pub clear_color: [f32; 4],
}

pub use engine_world::effects::PostProcessSettings;
fn post_values(settings: PostProcessSettings) -> [f32; 40] {
    [
        settings.saturation,
        settings.contrast,
        settings.brightness,
        settings.exposure,
        settings.vignette,
        settings.chromatic_aberration,
        settings.film_grain,
        settings.time,
        settings.distortion,
        settings.distortion_scale,
        settings.distortion_speed,
        0.,
        settings.bloom,
        settings.bloom_threshold,
        settings.bloom_radius,
        0.,
        settings.tint[0],
        settings.tint[1],
        settings.tint[2],
        1.,
        settings.overlay[0],
        settings.overlay[1],
        settings.overlay[2],
        settings.overlay[3],
        settings.overlay_multiply[0],
        settings.overlay_multiply[1],
        settings.overlay_multiply[2],
        1.,
        settings.overlay_add[0],
        settings.overlay_add[1],
        settings.overlay_add[2],
        settings.depth_of_field,
        settings.motion_blur,
        f32::from(u16::try_from(settings.motion_blur_samples).unwrap_or(u16::MAX)),
        settings.focus_distance,
        settings.focus_range,
        settings.temporal_weight,
        0.,
        0.,
        0.,
    ]
}

/// Observable resource lifecycle counters used by diagnostics and tests.
#[derive(Debug, Clone, Copy, Default, Eq, PartialEq)]
pub struct ViewportResourceStats {
    pub device_generations: u64,
    pub pipeline_generations: u64,
    pub target_generations: u64,
    pub mesh_uploads: u64,
    pub frame_count: u64,
}

impl TexturedMesh {
    /// A single colored triangle, used as the first-frame fixture.
    pub fn triangle() -> Self {
        Self {
            vertices: vec![
                MeshVertex {
                    position: [-0.75, -0.65, 0.5],
                    uv: [0.0, 1.0],
                },
                MeshVertex {
                    position: [0.75, -0.65, 0.5],
                    uv: [1.0, 1.0],
                },
                MeshVertex {
                    position: [0.0, 0.75, 0.5],
                    uv: [0.5, 0.0],
                },
            ],
            indices: vec![0, 1, 2],
            texture_rgba8: vec![236, 108, 70, 255],
            texture_width: 1,
            texture_height: 1,
            model_view_projection: identity_matrix(),
        }
    }

    /// An indexed textured quad with depth and transform, used as the M2 mesh fixture.
    pub fn checkerboard_quad() -> Self {
        Self {
            vertices: vec![
                MeshVertex {
                    position: [-0.8, -0.8, 0.5],
                    uv: [0.0, 1.0],
                },
                MeshVertex {
                    position: [0.8, -0.8, 0.5],
                    uv: [1.0, 1.0],
                },
                MeshVertex {
                    position: [0.8, 0.8, 0.5],
                    uv: [1.0, 0.0],
                },
                MeshVertex {
                    position: [-0.8, 0.8, 0.5],
                    uv: [0.0, 0.0],
                },
            ],
            indices: vec![0, 1, 2, 0, 2, 3],
            texture_rgba8: vec![
                245, 245, 245, 255, 35, 70, 150, 255, 35, 70, 150, 255, 245, 245, 245, 255,
            ],
            texture_width: 2,
            texture_height: 2,
            model_view_projection: [
                0.92, 0.12, 0.0, 0.0, -0.12, 0.92, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
        }
    }

    fn validate(&self) -> Result<(), RendererError> {
        if self.vertices.is_empty()
            || self.indices.is_empty()
            || !self.indices.len().is_multiple_of(3)
        {
            return Err(RendererError::InvalidMesh(
                "mesh needs vertices and triangle-list indices".to_owned(),
            ));
        }
        if self
            .indices
            .iter()
            .any(|index| *index as usize >= self.vertices.len())
        {
            return Err(RendererError::InvalidMesh(
                "mesh index is outside the vertex stream".to_owned(),
            ));
        }
        if self.texture_width == 0 || self.texture_height == 0 {
            return Err(RendererError::InvalidMesh(
                "texture dimensions must be non-zero".to_owned(),
            ));
        }
        let expected = u64::from(self.texture_width)
            .saturating_mul(u64::from(self.texture_height))
            .saturating_mul(4);
        if self.texture_rgba8.len() as u64 != expected {
            return Err(RendererError::InvalidMesh(
                "texture byte count does not match RGBA8 dimensions".to_owned(),
            ));
        }
        if self
            .vertices
            .iter()
            .flat_map(|vertex| vertex.position.into_iter().chain(vertex.uv))
            .chain(self.model_view_projection)
            .any(|value| !value.is_finite())
        {
            return Err(RendererError::InvalidMesh(
                "mesh contains non-finite values".to_owned(),
            ));
        }
        Ok(())
    }
}

/// CPU-readable rendered output with qualification metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedFrame {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Tightly packed RGBA8 rows.
    pub rgba8: Vec<u8>,
    /// Selected adapter/backend details.
    pub adapter: AdapterDiagnostics,
    /// CPU/GPU capture labels emitted by this render.
    pub labels: Vec<String>,
}

impl RenderedFrame {
    /// Stable SHA-256 hexadecimal digest for golden comparisons.
    pub fn digest_hex(&self) -> String {
        format!("{:x}", Sha256::digest(&self.rgba8))
    }
}

/// Recoverable backend failures.
#[derive(Debug, Error)]
pub enum RendererError {
    /// Every requested backend failed initialization.
    #[error("no requested graphics backend initialized: {attempts:?}")]
    InitializationFailed {
        /// Backend-specific attempt messages in order.
        attempts: Vec<String>,
    },
    /// WGSL failed parsing or validation.
    #[error("shader validation failed: {0}")]
    Shader(String),
    /// Mesh/source data is invalid.
    #[error("invalid mesh: {0}")]
    InvalidMesh(String),
    /// Render target dimensions exceed policy.
    #[error("invalid render extent {width}x{height}")]
    InvalidExtent {
        /// Requested width.
        width: u32,
        /// Requested height.
        height: u32,
    },
    /// A GPU mapping/submission operation failed.
    #[error("GPU operation failed: {0}")]
    Gpu(String),
    /// Native surface creation, configuration, acquisition, or presentation failed.
    #[error("surface operation failed: {0}")]
    Surface(String),
}

struct BackendContext {
    gpu_particles_capable: bool,
    device: wgpu::Device,
    queue: wgpu::Queue,
    diagnostics: AdapterDiagnostics,
    device_loss: Arc<Mutex<Option<String>>>,
}

/// Outcome of one native surface-frame request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceFrameStatus {
    /// A frame was submitted and presented.
    Presented,
    /// A lost/outdated swapchain was reconfigured, then the frame was presented.
    RecoveredAndPresented,
    /// Presentation is intentionally suspended for a zero-sized/minimized surface.
    SkippedMinimized,
    /// The compositor did not provide a frame before its deadline; callers may retry.
    TimedOut,
}

/// Real native `wgpu` surface hidden behind an engine-owned API.
///
/// The concrete surface, adapter, device, queue, and swapchain configuration never
/// cross this crate boundary. The owned native window keeps raw handles valid for the
/// complete surface lifetime.
#[cfg(not(target_os = "emscripten"))]
pub struct SurfaceRenderer {
    window: Arc<winit::window::Window>,
    request: BackendRequest,
    instance: wgpu::Instance,
    surface: wgpu::Surface<'static>,
    context: BackendContext,
    configuration: wgpu::SurfaceConfiguration,
    lifecycle: SurfaceLifecycle,
    presentation: SurfaceMeshRenderer,
}

#[cfg(not(target_os = "emscripten"))]
impl SurfaceRenderer {
    /// Creates a real presentation surface and selects the first compatible requested
    /// backend. A zero initial extent starts suspended and configures on the first resize.
    ///
    /// # Errors
    ///
    /// Returns ordered backend-attempt diagnostics or invalid extent/surface failures.
    pub fn new(
        window: Arc<winit::window::Window>,
        request: BackendRequest,
        width: u32,
        height: u32,
        scale_factor: f64,
    ) -> Result<Self, RendererError> {
        if width > MAX_RENDER_DIMENSION || height > MAX_RENDER_DIMENSION {
            return Err(RendererError::InvalidExtent { width, height });
        }
        pollster::block_on(Self::initialize(
            window,
            request,
            width,
            height,
            scale_factor,
        ))
    }

    async fn initialize(
        window: Arc<winit::window::Window>,
        request: BackendRequest,
        width: u32,
        height: u32,
        scale_factor: f64,
    ) -> Result<Self, RendererError> {
        let mut attempts = Vec::new();
        for (backend, bit, discrete_only) in request.candidates() {
            let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
            descriptor.backends = bit;
            let instance = wgpu::Instance::new(descriptor);
            let surface = match instance.create_surface(Arc::clone(&window)) {
                Ok(surface) => surface,
                Err(error) => {
                    attempts.push(format!("{backend:?}: surface creation failed: {error}"));
                    continue;
                }
            };
            let (adapter, device, queue) = match initialize_adapter(
                &instance,
                Some(&surface),
                discrete_only,
                "rustic-m2-surface-device",
            )
            .await
            {
                Ok(result) => result,
                Err(error) => {
                    attempts.push(format!(
                        "{backend:?} (discrete_only={discrete_only}): {error}"
                    ));
                    continue;
                }
            };
            let config_width = width.max(1);
            let config_height = height.max(1);
            let Some(configuration) =
                surface.get_default_config(&adapter, config_width, config_height)
            else {
                attempts.push(format!("{backend:?}: surface has no compatible format"));
                continue;
            };
            let info = adapter.get_info();
            let context = BackendContext::new(
                device,
                queue,
                AdapterDiagnostics {
                    backend,
                    adapter_name: info.name,
                    driver: info.driver,
                    driver_info: info.driver_info,
                    vendor: info.vendor,
                    device: info.device,
                },
                adapter.get_downlevel_capabilities().flags.contains(
                    wgpu::DownlevelFlags::COMPUTE_SHADERS | wgpu::DownlevelFlags::VERTEX_STORAGE,
                ),
            );
            let mut renderer = Self {
                window,
                request,
                instance,
                surface,
                presentation: SurfaceMeshRenderer::new(&context.device, configuration.format),
                context,
                configuration,
                lifecycle: SurfaceLifecycle::new(),
            };
            renderer.resize(width, height, scale_factor)?;
            return Ok(renderer);
        }
        Err(RendererError::InitializationFailed { attempts })
    }

    /// Selected adapter/backend details without exposing backend-native types.
    pub const fn diagnostics(&self) -> &AdapterDiagnostics {
        &self.context.diagnostics
    }

    /// Engine-owned surface lifecycle state.
    pub const fn lifecycle(&self) -> SurfaceLifecycle {
        self.lifecycle
    }

    /// Applies a physical resize/DPI event and reconfigures only for non-zero extents.
    ///
    /// # Errors
    ///
    /// Returns an invalid-extent error when policy limits are exceeded.
    pub fn resize(
        &mut self,
        width: u32,
        height: u32,
        scale_factor: f64,
    ) -> Result<(), RendererError> {
        if width > MAX_RENDER_DIMENSION || height > MAX_RENDER_DIMENSION {
            return Err(RendererError::InvalidExtent { width, height });
        }
        self.lifecycle.configure(width, height, scale_factor);
        if width == 0 || height == 0 {
            return Ok(());
        }
        self.configuration.width = width;
        self.configuration.height = height;
        self.surface
            .configure(&self.context.device, &self.configuration);
        Ok(())
    }

    /// Renders and presents one indexed textured/depth-tested frame.
    ///
    /// # Errors
    ///
    /// Returns mesh, GPU, or unrecoverable surface acquisition failures. Lost and
    /// outdated swapchains are reconfigured once before retrying.
    pub fn render(&mut self, mesh: &TexturedMesh) -> Result<SurfaceFrameStatus, RendererError> {
        mesh.validate()?;
        if !matches!(self.lifecycle.state(), SurfaceState::Active { .. }) {
            return Ok(SurfaceFrameStatus::SkippedMinimized);
        }
        let _ = self.context.device.poll(wgpu::PollType::Poll);
        let mut recovered = self.recover_lost_device()?;
        let mut acquisition_attempts = 0_u8;
        let (frame, suboptimal) = loop {
            acquisition_attempts = acquisition_attempts.saturating_add(1);
            match self.surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(frame) => break (frame, false),
                wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                    recovered = true;
                    break (frame, true);
                }
                wgpu::CurrentSurfaceTexture::Timeout => {
                    return Ok(SurfaceFrameStatus::TimedOut);
                }
                wgpu::CurrentSurfaceTexture::Occluded => {
                    return Ok(SurfaceFrameStatus::SkippedMinimized);
                }
                wgpu::CurrentSurfaceTexture::Outdated if acquisition_attempts == 1 => {
                    self.lifecycle.mark_lost();
                    self.surface
                        .configure(&self.context.device, &self.configuration);
                    self.lifecycle.configure(
                        self.configuration.width,
                        self.configuration.height,
                        self.window.scale_factor(),
                    );
                    recovered = true;
                }
                wgpu::CurrentSurfaceTexture::Lost if acquisition_attempts == 1 => {
                    self.lifecycle.mark_lost();
                    self.surface = self
                        .instance
                        .create_surface(Arc::clone(&self.window))
                        .map_err(|error| RendererError::Surface(error.to_string()))?;
                    self.surface
                        .configure(&self.context.device, &self.configuration);
                    self.lifecycle.configure(
                        self.configuration.width,
                        self.configuration.height,
                        self.window.scale_factor(),
                    );
                    recovered = true;
                }
                wgpu::CurrentSurfaceTexture::Outdated => {
                    return Err(RendererError::Surface(
                        "surface remained outdated after reconfiguration".to_owned(),
                    ));
                }
                wgpu::CurrentSurfaceTexture::Lost => {
                    return Err(RendererError::Surface(
                        "surface remained lost after recreation".to_owned(),
                    ));
                }
                wgpu::CurrentSurfaceTexture::Validation => {
                    return Err(RendererError::Surface(
                        "surface acquisition raised a validation error".to_owned(),
                    ));
                }
            }
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let command = self.presentation.encode(
            &self.context,
            self.configuration.width,
            self.configuration.height,
            &view,
            mesh,
        )?;
        self.context.queue.submit([command]);
        self.context.queue.present(frame);
        // Device-loss callbacks are dispatched asynchronously. Poll without blocking so a
        // loss reported by this submission is rebuilt before the next event-loop frame.
        let _ = self.context.device.poll(wgpu::PollType::Poll);
        if suboptimal {
            self.surface
                .configure(&self.context.device, &self.configuration);
        }
        Ok(if recovered {
            SurfaceFrameStatus::RecoveredAndPresented
        } else {
            SurfaceFrameStatus::Presented
        })
    }

    fn recover_lost_device(&mut self) -> Result<bool, RendererError> {
        let Some(reason) = self.context.take_device_loss() else {
            return Ok(false);
        };
        self.lifecycle.mark_lost();
        let replacement = pollster::block_on(Self::initialize(
            Arc::clone(&self.window),
            self.request,
            self.configuration.width,
            self.configuration.height,
            self.window.scale_factor(),
        ))
        .map_err(|error| {
            RendererError::Gpu(format!(
                "device loss ({reason}) could not be recovered: {error}"
            ))
        })?;
        *self = replacement;
        Ok(true)
    }
}

impl BackendContext {
    fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        diagnostics: AdapterDiagnostics,
        gpu_particles_capable: bool,
    ) -> Self {
        let device_loss = Arc::new(Mutex::new(None));
        let callback_state = Arc::clone(&device_loss);
        device.set_device_lost_callback(move |reason, message| {
            if let Ok(mut loss) = callback_state.lock() {
                *loss = Some(format!("{reason:?}: {message}"));
            }
        });
        Self {
            gpu_particles_capable,
            device,
            queue,
            diagnostics,
            device_loss,
        }
    }

    fn take_device_loss(&self) -> Option<String> {
        self.device_loss
            .lock()
            .ok()
            .and_then(|mut loss| loss.take())
    }

    async fn initialize(request: BackendRequest) -> Result<Self, RendererError> {
        let mut attempts = Vec::new();
        for (backend, bit, discrete_only) in request.candidates() {
            let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
            descriptor.backends = bit;
            let instance = wgpu::Instance::new(descriptor);
            let (adapter, device, queue) = match initialize_adapter(
                &instance,
                None,
                discrete_only,
                "rustic-m2-device",
            )
            .await
            {
                Ok(result) => result,
                Err(error) => {
                    attempts.push(format!(
                        "{backend:?} (discrete_only={discrete_only}): {error}"
                    ));
                    continue;
                }
            };
            let info = adapter.get_info();
            return Ok(Self::new(
                device,
                queue,
                AdapterDiagnostics {
                    backend,
                    adapter_name: info.name,
                    driver: info.driver,
                    driver_info: info.driver_info,
                    vendor: info.vendor,
                    device: info.device,
                },
                adapter.get_downlevel_capabilities().flags.contains(
                    wgpu::DownlevelFlags::COMPUTE_SHADERS | wgpu::DownlevelFlags::VERTEX_STORAGE,
                ),
            ));
        }
        Err(RendererError::InitializationFailed { attempts })
    }
}

/// Validates WGSL and converts reflection into engine-owned records.
///
/// # Errors
///
/// Returns [`RendererError::Shader`] with parser or validator context for malformed WGSL.
pub fn validate_and_reflect_wgsl(source: &str) -> Result<ShaderReflection, RendererError> {
    let module = naga::front::wgsl::parse_str(source)
        .map_err(|error| RendererError::Shader(error.emit_to_string(source)))?;
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    validator
        .validate(&module)
        .map_err(|error| RendererError::Shader(error.to_string()))?;

    let mut reflection = ShaderReflection::default();
    for entry in &module.entry_points {
        let stage = match entry.stage {
            naga::ShaderStage::Vertex => ShaderStage::Vertex,
            naga::ShaderStage::Fragment => ShaderStage::Fragment,
            naga::ShaderStage::Compute => ShaderStage::Compute,
            _ => continue,
        };
        reflection.entry_points.push((entry.name.clone(), stage));
        if entry.stage == naga::ShaderStage::Vertex {
            for argument in &entry.function.arguments {
                match argument.binding {
                    Some(naga::Binding::Location { location, .. }) => {
                        reflection.vertex_locations.push(location);
                    }
                    None => {
                        if let naga::TypeInner::Struct { ref members, .. } =
                            module.types[argument.ty].inner
                        {
                            for member in members {
                                if let Some(naga::Binding::Location { location, .. }) =
                                    member.binding
                                {
                                    reflection.vertex_locations.push(location);
                                }
                            }
                        }
                    }
                    Some(_) => {}
                }
            }
        }
    }
    for (_, variable) in module.global_variables.iter() {
        let Some(binding) = variable.binding.as_ref() else {
            continue;
        };
        let kind = match variable.space {
            naga::AddressSpace::Uniform => BindingKind::UniformBuffer,
            naga::AddressSpace::Storage { access }
                if access.contains(naga::StorageAccess::STORE) =>
            {
                BindingKind::StorageBuffer
            }
            naga::AddressSpace::Storage { .. } => BindingKind::ReadOnlyStorageBuffer,
            naga::AddressSpace::Handle => match module.types[variable.ty].inner {
                naga::TypeInner::Sampler { .. } => BindingKind::Sampler,
                naga::TypeInner::Image {
                    class: naga::ImageClass::Storage { .. },
                    ..
                } => BindingKind::StorageTexture,
                _ => BindingKind::SampledTexture,
            },
            _ => continue,
        };
        reflection.bindings.push(ShaderBinding {
            group: binding.group,
            binding: binding.binding,
            kind,
            name: variable.name.clone(),
        });
    }
    reflection
        .entry_points
        .sort_by(|left, right| left.0.cmp(&right.0));
    reflection
        .bindings
        .sort_by_key(|binding| (binding.group, binding.binding));
    reflection.vertex_locations.sort_unstable();
    reflection.vertex_locations.dedup();
    Ok(reflection)
}

/// Renders a triangle or indexed textured mesh into a CPU-readable RGBA frame.
///
/// # Errors
///
/// Returns a structured initialization, validation, or GPU error. Callers can retry with
/// another explicit backend without changing project settings.
pub fn render_offscreen(
    request: BackendRequest,
    width: u32,
    height: u32,
    mesh: &TexturedMesh,
) -> Result<RenderedFrame, RendererError> {
    if width == 0 || height == 0 || width > MAX_RENDER_DIMENSION || height > MAX_RENDER_DIMENSION {
        return Err(RendererError::InvalidExtent { width, height });
    }
    mesh.validate()?;
    let _reflection = validate_and_reflect_wgsl(MESH_SHADER)?;
    let context = pollster::block_on(BackendContext::initialize(request))?;
    render_with_context(&context, width, height, mesh)
}

#[derive(Clone, Copy)]
struct GeometryBounds {
    center: glam::Vec3,
    extent: glam::Vec3,
}

impl GeometryBounds {
    fn new(vertices: &[ViewportVertex]) -> Self {
        let mut min = glam::Vec3::splat(f32::INFINITY);
        let mut max = glam::Vec3::splat(f32::NEG_INFINITY);
        for vertex in vertices {
            let point = glam::Vec3::from_array(vertex.position);
            min = min.min(point);
            max = max.max(point);
        }
        Self {
            center: min * 0.5 + max * 0.5,
            extent: max * 0.5 - min * 0.5,
        }
    }

    fn in_view(self, clip: glam::Mat4) -> bool {
        let [x, y, z, w] = [clip.row(0), clip.row(1), clip.row(2), clip.row(3)];
        // WebGPU uses 0 <= z <= w. Test each plane against the full local-space box.
        ![w + x, w - x, w + y, w - y, z, w - z]
            .into_iter()
            .any(|plane| {
                let normal = plane.truncate();
                let distance = normal.dot(self.center) + plane.w;
                let radius = normal.abs().dot(self.extent);
                let tolerance = 8.0
                    * f32::EPSILON
                    * (normal.abs().dot(self.center.abs()) + plane.w.abs() + radius);
                distance + radius < -tolerance
            })
    }
}

fn mesh_can_deform(mesh: &ViewportMesh) -> bool {
    mesh.textures
        .wind_response
        .is_some_and(|response| response != 0.)
        || mesh
            .textures
            .maps
            .contains_key(&engine_world::TextureMap::Height)
}

struct CachedViewportMesh {
    geometry: std::sync::Arc<ViewportGeometry>,
    bounds: GeometryBounds,
    digest: [u8; 32],
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
}

struct CachedViewportInstance {
    values: Vec<f32>,
    uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

struct ViewportTargets {
    width: u32,
    height: u32,
    color: wgpu::Texture,
    color_view: wgpu::TextureView,
    multisample_color_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    readback: wgpu::Buffer,
    padded_bytes_per_row: u32,
}

#[cfg(target_os = "emscripten")]
struct PendingViewportReadback {
    receiver: mpsc::Receiver<Result<(), String>>,
}

/// Persistent engine-owned editor viewport renderer.
///
/// Device, queue, pipelines, bind groups, mesh buffers, and size-dependent targets are retained;
/// no backend type crosses this crate's public API.
pub struct SceneViewportRenderer {
    effects: effects::EffectsRenderer,
    gpu_particles: Option<gpu_particles::GpuParticles>,
    materials: material::MaterialCache,
    through_outlines: outline::ThroughWallOutlines,
    effect_frame: engine_world::effects::EffectFrame,
    post: post::PostRenderer,
    depth_capture: depth::DepthCapture,
    post_settings: PostProcessSettings,
    sky: sky::SkyRenderer,
    reflections: reflections::ReflectionCache,
    surfaces: surface::SurfaceCache,
    environment_root: std::path::PathBuf,
    effect_asset_paths: HashMap<engine_world::AssetId, String>,
    request: BackendRequest,
    context: BackendContext,
    bind_layout: wgpu::BindGroupLayout,
    lighting_uniform: wgpu::Buffer,
    shadows: shadows::Shadows,
    solid_pipeline: wgpu::RenderPipeline,
    double_sided_pipeline: wgpu::RenderPipeline,
    outline_pipeline: wgpu::RenderPipeline,
    highlights: highlight::Highlights,
    line_pipeline: wgpu::RenderPipeline,
    meshes: HashMap<u64, CachedViewportMesh>,
    instances: HashMap<(u64, u32), CachedViewportInstance>,
    grid: Option<CachedViewportMesh>,
    targets: Option<ViewportTargets>,
    #[cfg(target_os = "emscripten")]
    pending_readback: Option<PendingViewportReadback>,
    stats: ViewportResourceStats,
}

impl SceneViewportRenderer {
    /// Initializes the selected graphics backend and all size-independent resources once.
    ///
    /// # Errors
    ///
    /// Returns shader-validation or ordered backend/device initialization diagnostics.
    #[allow(
        clippy::too_many_lines,
        reason = "the renderer initializes and validates its shared pipeline layouts together"
    )]
    pub fn new(request: BackendRequest) -> Result<Self, RendererError> {
        validate_and_reflect_wgsl(VIEWPORT_SHADER)?;
        let context = pollster::block_on(BackendContext::initialize(request))?;
        let bind_layout = viewport_bind_layout(&context.device);
        let lighting_uniform = viewport_lighting_buffer(&context.device);
        let surfaces = surface::SurfaceCache::new(&context.device);
        let reflections = reflections::ReflectionCache::new(&context.device);
        debug_assert!(VIEWPORT_SHADER.contains(shadows::SHADOW_WGSL));
        let shadow_shader = context
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("shared-shadow-surface-shader"),
                source: wgpu::ShaderSource::Wgsl(VIEWPORT_SHADER.into()),
            });
        let shadows = shadows::Shadows::new(
            &context.device,
            &shadow_shader,
            &bind_layout,
            &surfaces.layout,
        );
        let solid_pipeline = viewport_pipeline(
            &context.device,
            &bind_layout,
            &surfaces.layout,
            &reflections.layout,
            &shadows.layout,
            ViewportPass::Solid,
            "rustic-viewport-solid-pipeline",
        );
        let double_sided_pipeline = viewport_pipeline(
            &context.device,
            &bind_layout,
            &surfaces.layout,
            &reflections.layout,
            &shadows.layout,
            ViewportPass::DoubleSided,
            "rustic-viewport-double-sided-pipeline",
        );
        let outline_pipeline = viewport_pipeline(
            &context.device,
            &bind_layout,
            &surfaces.layout,
            &reflections.layout,
            &shadows.layout,
            ViewportPass::SelectionOutline,
            "rustic-viewport-outline-pipeline",
        );
        let line_pipeline = viewport_pipeline(
            &context.device,
            &bind_layout,
            &surfaces.layout,
            &reflections.layout,
            &shadows.layout,
            ViewportPass::Lines,
            "rustic-viewport-grid-pipeline",
        );
        let sky = sky::SkyRenderer::new(&context.device, &context.queue)?;
        let post = post::PostRenderer::new(&context.device)?;
        let highlights = highlight::Highlights::new(&context.device);
        let depth_capture = depth::DepthCapture::new(&context.device, &surfaces.layout)?;
        let through_outlines = outline::ThroughWallOutlines::new(&context.device, &bind_layout);
        let effects = effects::EffectsRenderer::new(&context.device)?;
        let gpu_particles = if context.gpu_particles_capable {
            gpu_particles::GpuParticles::new(&context.device)?
        } else {
            None
        };
        Ok(Self {
            sky,
            reflections,
            post,
            depth_capture,
            effects,
            gpu_particles,
            materials: material::MaterialCache::default(),
            through_outlines,
            effect_frame: engine_world::effects::EffectFrame::default(),
            post_settings: PostProcessSettings::default(),
            surfaces,
            environment_root: std::path::PathBuf::new(),
            effect_asset_paths: HashMap::new(),
            request,
            context,
            bind_layout,
            lighting_uniform,
            shadows,
            solid_pipeline,
            double_sided_pipeline,
            outline_pipeline,
            highlights,
            line_pipeline,
            meshes: HashMap::new(),
            instances: HashMap::new(),
            grid: None,
            targets: None,
            #[cfg(target_os = "emscripten")]
            pending_readback: None,
            stats: ViewportResourceStats {
                device_generations: 1,
                pipeline_generations: 1,
                ..ViewportResourceStats::default()
            },
        })
    }

    /// Resolves scene sky image paths against a project or immutable play snapshot.
    pub fn set_environment_root(&mut self, root: impl Into<std::path::PathBuf>) {
        self.environment_root = root.into();
        self.effect_asset_paths.clear();
        if let Ok(report) = engine_assets::scan_sidecars(&self.environment_root.join("assets")) {
            for asset in report.entries {
                self.effect_asset_paths.insert(
                    asset.meta.asset_id,
                    format!(
                        "assets/{}",
                        asset.source_relative.to_string_lossy().replace('\\', "/")
                    ),
                );
            }
        }
        self.surfaces.clear();
        self.reflections.clear();
        self.effects.clear_textures();
        self.materials.clear();
        self.post.clear();
        self.depth_capture.reset();
        if let Some(gpu) = &mut self.gpu_particles {
            gpu.clear();
        }
    }

    /// Installs the immutable simulation extraction consumed by the next render.
    /// # Errors
    /// Rejects non-finite camera post-processing inputs.
    pub fn set_effect_frame(
        &mut self,
        frame: &engine_world::effects::EffectFrame,
    ) -> Result<(), RendererError> {
        let missing = frame
            .particles
            .iter()
            .filter_map(|p| p.texture)
            .chain(frame.geometry.iter().filter_map(|g| g.texture))
            .chain(frame.fog.iter().filter_map(|f| f.noise_texture))
            .chain(frame.distortions.iter().filter_map(|f| f.noise_texture))
            .chain(frame.flares.iter().filter_map(|f| f.texture))
            .chain(frame.overlays.iter().filter_map(|f| f.screen_mask))
            .chain(frame.surfaces.iter().flat_map(|f| {
                [f.noise_texture, f.mask_texture, f.distortion_texture]
                    .into_iter()
                    .flatten()
            }))
            .any(|id| !self.effect_asset_paths.contains_key(&id));
        if missing
            && let Ok(report) = engine_assets::scan_sidecars(&self.environment_root.join("assets"))
        {
            for entry in report.entries {
                self.effect_asset_paths.insert(
                    entry.meta.asset_id,
                    format!(
                        "assets/{}",
                        entry.source_relative.to_string_lossy().replace('\\', "/")
                    ),
                );
            }
        }
        self.set_post_process(frame.post)?;
        self.effect_frame = frame.clone();
        Ok(())
    }

    /// Applies validated camera adjustments on subsequent frames. Bloom and
    /// exposure process linear HDR radiance before the final display tone map.
    /// # Errors
    /// Rejects non-finite post-processing inputs before uploading uniforms.
    pub fn set_post_process(&mut self, settings: PostProcessSettings) -> Result<(), RendererError> {
        if post_values(settings).iter().any(|v| !v.is_finite()) {
            return Err(RendererError::InvalidMesh(
                "post-process settings must be finite".into(),
            ));
        }
        self.post_settings = settings;
        self.effect_frame.post = settings;
        Ok(())
    }

    /// Reports retained shadow maps, caster draws and lights omitted by the bounded atlas.
    pub fn shadow_stats(&self) -> ShadowStats {
        self.shadows.stats()
    }

    /// Reports whether this renderer owns a qualified compute/vertex-storage particle path.
    pub fn gpu_particles_supported(&self) -> bool {
        self.gpu_particles.is_some()
    }
    /// Identifies GPU state so scene runtimes can resend commands after device recovery.
    pub fn gpu_particle_context(&self) -> Option<u64> {
        self.gpu_particles
            .as_ref()
            .map(gpu_particles::GpuParticles::context_id)
    }
    /// Returns commands encoded by successful particle compute submissions.
    pub fn take_gpu_particle_acknowledgements(&mut self) -> Vec<(engine_world::EntityId, u64)> {
        self.gpu_particles
            .as_mut()
            .map_or_else(Vec::new, gpu_particles::GpuParticles::take_acknowledgements)
    }
    pub const fn stats(&self) -> ViewportResourceStats {
        self.stats
    }

    pub fn diagnostics(&self) -> &AdapterDiagnostics {
        &self.context.diagnostics
    }

    /// Renders the scene, returning `None` for a minimized/zero-sized viewport.
    /// Browser readback also returns `None` until a later animation frame can
    /// observe GPU completion; it never blocks the browser event loop.
    ///
    /// # Errors
    ///
    /// Returns invalid scene/extent, GPU submission/readback, or recovery initialization errors.
    pub fn render(
        &mut self,
        width: u32,
        height: u32,
        scene: &ViewportScene,
    ) -> Result<Option<RenderedFrame>, RendererError> {
        self.render_at_time(width, height, scene, 0.0)
    }

    /// Renders a gameplay frame using elapsed time for the scene's sky clock.
    /// A zero interval shows the authored start hour.
    ///
    /// # Errors
    ///
    /// Returns invalid scene, clock, viewport or GPU errors.
    #[allow(
        clippy::too_many_lines,
        reason = "one render transaction keeps resource preparation, encoding, and readback auditable"
    )]
    pub fn render_at_time(
        &mut self,
        width: u32,
        height: u32,
        scene: &ViewportScene,
        elapsed_seconds: f64,
    ) -> Result<Option<RenderedFrame>, RendererError> {
        if width == 0 || height == 0 {
            return Ok(None);
        }
        if width > MAX_RENDER_DIMENSION || height > MAX_RENDER_DIMENSION {
            return Err(RendererError::InvalidExtent { width, height });
        }
        if scene
            .view_projection
            .into_iter()
            .chain(scene.clear_color)
            .any(|value| !value.is_finite())
        {
            return Err(RendererError::InvalidMesh(
                "viewport scene contains non-finite values".to_owned(),
            ));
        }
        if self.context.take_device_loss().is_some() {
            let previous = self.stats;
            let root = self.environment_root.clone();
            let post_settings = self.post_settings;
            let effect_frame = self.effect_frame.clone();
            *self = Self::new(self.request)?;
            self.post_settings = post_settings;
            self.effect_frame = effect_frame;
            self.set_environment_root(root);
            self.stats.frame_count = previous.frame_count;
            self.stats.device_generations = previous.device_generations.saturating_add(1);
            self.stats.pipeline_generations = previous.pipeline_generations.saturating_add(1);
        }
        if !scene.environment.is_valid()
            || !elapsed_seconds.is_finite()
            || scene.camera_position.iter().any(|v| !v.is_finite())
        {
            return Err(RendererError::InvalidMesh(
                "invalid scene environment, clock or camera position".to_owned(),
            ));
        }
        #[cfg(target_os = "emscripten")]
        if let Some(pending) = &self.pending_readback {
            self.context
                .device
                .poll(wgpu::PollType::Poll)
                .map_err(|e| RendererError::Gpu(e.to_string()))?;
            match pending.receiver.try_recv() {
                Ok(result) => result.map_err(RendererError::Gpu)?,
                Err(mpsc::TryRecvError::Empty) => return Ok(None),
                Err(error) => {
                    return Err(RendererError::Gpu(format!(
                        "browser GPU readback did not complete: {error}"
                    )));
                }
            }
            let targets = self
                .targets
                .as_ref()
                .ok_or_else(|| RendererError::Gpu("browser render targets disappeared".into()))?;
            let (width, height) = (targets.width, targets.height);
            let rgba8 = mapped_viewport_pixels(targets)?;
            self.pending_readback = None;
            return Ok(Some(self.completed_frame(width, height, rgba8)));
        }
        let mut resolved_scene = scene.clone();
        let environment = &mut resolved_scene.environment;
        let hour = (environment.enabled && environment.time.enabled)
            .then(|| environment.time.hour_at(elapsed_seconds));
        if let Some(hour) = hour {
            sky::apply_time_lighting(environment, hour);
        }
        resolve_effect_textures(
            &mut resolved_scene,
            &self.effect_frame,
            &self.effect_asset_paths,
        );
        self.materials.resolve(
            &mut resolved_scene,
            &self.effect_frame,
            &self.environment_root,
            &self.effect_asset_paths,
        )?;
        let scene = &resolved_scene;
        self.surfaces.prepare(
            &self.context.device,
            &self.context.queue,
            &self.environment_root,
            scene,
        )?;
        self.reflections.prepare(
            &self.context.device,
            &self.context.queue,
            &self.environment_root,
            &self.effect_frame,
            &self.effect_asset_paths,
        )?;
        if let Some(gpu) = &mut self.gpu_particles {
            let mut gpu_encoder =
                self.context
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("particle-compute-before-capture"),
                    });
            gpu.prepare(
                &self.context.device,
                &self.context.queue,
                &mut gpu_encoder,
                &self.effect_frame.gpu_emitters,
                glam::Mat4::from_cols_array(&scene.view_projection),
                glam::Vec3::from_array(scene.camera_position),
            )?;
            self.context.queue.submit([gpu_encoder.finish()]);
            gpu.commit_submission();
        }
        self.prepare_shadows(scene)?;
        self.update_reflection_captures(scene, hour, elapsed_seconds)?;
        let active_meshes: std::collections::HashSet<_> = scene
            .meshes
            .iter()
            .map(|mesh| mesh.mesh_key)
            .chain(scene.guides.iter().map(|guide| guide.key))
            .collect();
        let camera_position = scene.camera_position;
        let mut visible_scene = resolved_scene;
        let camera_layers = self
            .effect_frame
            .camera_visibility_layers
            .unwrap_or(u32::MAX);
        visible_scene.meshes.retain(|mesh| {
            mesh.textures.visibility_layers & camera_layers != 0
                && mesh.textures.effect_source.is_none_or(|source| {
                    effect_in_view(
                        &self.effect_frame,
                        source,
                        glam::Vec3::from_array(camera_position),
                    )
                })
        });
        decals::apply_view_fade(
            &mut visible_scene,
            &self.effect_frame,
            glam::Vec3::from_array(camera_position),
        );
        let scene = &visible_scene;
        let environment = &scene.environment;
        let draw_sky = !environment.sky_hidden
            && (scene.default_sky || environment.enabled || environment.clouds_enabled);
        if draw_sky {
            self.sky.prepare(
                &self.context.device,
                &self.context.queue,
                &self.environment_root,
                scene,
                hour,
                elapsed_seconds,
            )?;
        }
        let mut transparent_frame = self.effect_frame.clone();
        transparent_frame
            .particles
            .extend(self.materials.boundary_particles(
                scene,
                &self.effect_frame,
                &self.environment_root,
            )?);
        transparent_frame.particles.retain(|p| {
            effect_in_view(
                &self.effect_frame,
                p.entity,
                glam::Vec3::from_array(scene.camera_position),
            ) && {
                self.effect_frame
                    .effect_layers
                    .get(&p.entity)
                    .copied()
                    .unwrap_or(u32::MAX)
                    & camera_layers
                    != 0
            }
        });
        transparent_frame.geometry.retain(|g| {
            effect_in_view(
                &self.effect_frame,
                g.entity,
                glam::Vec3::from_array(scene.camera_position),
            ) && {
                self.effect_frame
                    .effect_layers
                    .get(&g.entity)
                    .copied()
                    .unwrap_or(u32::MAX)
                    & camera_layers
                    != 0
            }
        });
        let clip_from_world = glam::Mat4::from_cols_array(&visible_scene.view_projection);
        visible_scene.meshes.retain(|mesh| {
            mesh_can_deform(mesh)
                || mesh.selected
                || self.meshes.get(&mesh.mesh_key).is_none_or(|gpu| {
                    gpu.bounds
                        .in_view(clip_from_world * glam::Mat4::from_cols_array(&mesh.model))
                })
        });
        let scene = &visible_scene;
        self.depth_capture.prepare(
            &self.context.device,
            &self.context.queue,
            width,
            height,
            scene,
            &self.effect_frame,
        );
        if let Some(depth) = self.depth_capture.view() {
            self.effects.set_depth(&self.context.device, depth);
        }
        self.effects.prepare(
            &self.context.device,
            &self.context.queue,
            &transparent_frame,
            scene.view_projection,
            scene.camera_position,
            &self.environment_root,
            &self.effect_asset_paths,
        )?;
        self.ensure_targets(width, height);
        self.through_outlines.prepare(
            &self.context.device,
            &self.context.queue,
            width,
            height,
            &self.effect_frame,
        );
        if let (Some(targets), Some(depth_view), Some(motion)) = (
            &self.targets,
            self.depth_capture.view(),
            self.depth_capture.motion_view(),
        ) {
            self.post.prepare(
                &self.context.device,
                &self.context.queue,
                &targets.color_view,
                depth_view,
                motion,
                width,
                height,
                &self.effect_frame,
                &self.environment_root,
                &self.effect_asset_paths,
            )?;
        }
        self.write_lighting(scene);
        self.ensure_grid(scene, width, height)?;
        for guide in &scene.guides {
            self.ensure_guide(guide)?;
            self.ensure_instance((guide.key, 0));
            self.write_instance(
                (guide.key, 0),
                identity_matrix(),
                guide.color,
                true,
                scene,
                None,
            );
        }
        for mesh in &scene.meshes {
            self.ensure_instance((mesh.instance_key, 0));
            self.write_instance(
                (mesh.instance_key, 0),
                mesh.model,
                mesh.color,
                false,
                scene,
                Some(mesh),
            );
            if mesh.selected {
                let outline_key = (mesh.instance_key, SELECTION_STENCIL);
                self.ensure_instance(outline_key);
                self.write_instance(
                    outline_key,
                    self.effect_frame
                        .outlines
                        .iter()
                        .find(|outline| {
                            outline
                                .targets
                                .iter()
                                .any(|id| effect_entity_matches(*id, mesh.instance_key))
                        })
                        .map_or_else(
                            || selection_outline_model(mesh, scene.view_projection, width, height),
                            |outline| {
                                selection_outline_model_with_width(
                                    mesh,
                                    scene.view_projection,
                                    width,
                                    height,
                                    outline.thickness,
                                )
                            },
                        ),
                    self.effect_frame
                        .outlines
                        .iter()
                        .find(|outline| {
                            outline
                                .targets
                                .iter()
                                .any(|id| effect_entity_matches(*id, mesh.instance_key))
                        })
                        .map_or([1.0, 0.48, 0.04, 1.0], |o| o.color),
                    true,
                    scene,
                    None,
                );
            }
        }
        self.write_instance(
            (u64::MAX, 0),
            identity_matrix(),
            [0.28, 0.31, 0.35, 1.0],
            true,
            scene,
            None,
        );

        self.meshes.retain(|key, _| active_meshes.contains(key));
        let active_instances: std::collections::HashSet<_> = scene
            .meshes
            .iter()
            .flat_map(|mesh| {
                [(mesh.instance_key, 0)].into_iter().chain(
                    mesh.selected
                        .then_some((mesh.instance_key, SELECTION_STENCIL)),
                )
            })
            .chain(scene.guides.iter().map(|guide| (guide.key, 0)))
            .chain([(u64::MAX, 0)])
            .collect();
        self.instances
            .retain(|key, _| active_instances.contains(key));

        let targets = self.targets.as_ref().ok_or_else(|| {
            RendererError::Gpu("non-zero viewport target was not created".to_owned())
        })?;
        let mut encoder =
            self.context
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("rustic-viewport-command-encoder"),
                });

        self.depth_capture
            .encode(&mut encoder, scene, &self.meshes, &self.surfaces);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rustic-viewport-main-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.multisample_color_view,
                    resolve_target: Some(&targets.color_view),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: f64::from(display_channel_radiance(scene.clear_color[0])),
                            g: f64::from(display_channel_radiance(scene.clear_color[1])),
                            b: f64::from(display_channel_radiance(scene.clear_color[2])),
                            a: f64::from(scene.clear_color[3]),
                        }),
                        store: wgpu::StoreOp::Discard,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0),
                        store: wgpu::StoreOp::Discard,
                    }),
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });

            if draw_sky {
                self.sky.draw(&mut pass);
            }
            pass.set_bind_group(1, self.surfaces.default_group(), &[]);
            pass.set_bind_group(2, self.reflections.get(None), &[]);
            pass.set_bind_group(3, &self.shadows.bind, &[]);
            if let Some(grid) = &self.grid {
                let key = (u64::MAX, 0);
                if let Some(instance) = self.instances.get(&key) {
                    pass.set_pipeline(if self.grid_ribbons() {
                        &self.double_sided_pipeline
                    } else {
                        &self.line_pipeline
                    });
                    pass.set_bind_group(0, &instance.bind_group, &[]);
                    pass.set_vertex_buffer(0, grid.vertices.slice(..));
                    pass.set_index_buffer(grid.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..grid.index_count, 0, 0..1);
                }
            }

            // Stencil masks the editor selection outline from visible surfaces.
            for stencil in [0, SELECTION_STENCIL] {
                for mesh in &scene.meshes {
                    let pipeline = match stencil {
                        SELECTION_STENCIL => {
                            if !mesh.selected
                                || self.effect_frame.outlines.iter().any(|outline| {
                                    outline.through_walls
                                        && outline
                                            .targets
                                            .iter()
                                            .any(|id| effect_entity_matches(*id, mesh.instance_key))
                                })
                            {
                                continue;
                            }
                            &self.outline_pipeline
                        }
                        _ if mesh.double_sided => &self.double_sided_pipeline,
                        _ => &self.solid_pipeline,
                    };
                    pass.set_pipeline(pipeline);
                    let reference = if stencil == 0 {
                        u32::from(mesh.selected) * SELECTION_STENCIL
                    } else {
                        stencil
                    };
                    pass.set_stencil_reference(reference);
                    let instance_key = (mesh.instance_key, stencil);
                    let (Some(gpu_mesh), Some(instance)) = (
                        self.meshes.get(&mesh.mesh_key),
                        self.instances.get(&instance_key),
                    ) else {
                        continue;
                    };
                    pass.set_bind_group(0, &instance.bind_group, &[]);
                    pass.set_bind_group(1, self.surfaces.group(&mesh.textures), &[]);
                    pass.set_bind_group(2, self.reflections.get_for_mesh(mesh.instance_key), &[]);
                    pass.set_vertex_buffer(0, gpu_mesh.vertices.slice(..));
                    pass.set_index_buffer(gpu_mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..gpu_mesh.index_count, 0, 0..1);
                }
            }

            pass.set_pipeline(&self.line_pipeline);
            pass.set_bind_group(1, self.surfaces.default_group(), &[]);
            pass.set_bind_group(2, self.reflections.get(None), &[]);
            for guide in &scene.guides {
                let (Some(gpu_mesh), Some(instance)) = (
                    self.meshes.get(&guide.key),
                    self.instances.get(&(guide.key, 0)),
                ) else {
                    continue;
                };
                pass.set_bind_group(0, &instance.bind_group, &[]);
                pass.set_vertex_buffer(0, gpu_mesh.vertices.slice(..));
                pass.set_index_buffer(gpu_mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..gpu_mesh.index_count, 0, 0..1);
            }
            self.effects.draw(&mut pass);
            if let Some(gpu) = &self.gpu_particles {
                gpu.render_layers(
                    &mut pass,
                    self.effect_frame
                        .camera_visibility_layers
                        .unwrap_or(u32::MAX),
                );
            }
        }
        self.through_outlines.encode(
            &mut encoder,
            scene,
            &self.effect_frame,
            &self.meshes,
            &self.instances,
            &targets.color_view,
        );
        let (output, display_view) = self
            .post
            .render(&self.context.queue, &mut encoder, scene, &self.effect_frame)
            .ok_or_else(|| RendererError::Gpu("HDR post targets missing".into()))?;
        self.highlights.encode(
            &self.context,
            &mut encoder,
            scene,
            &self.meshes,
            &self.surfaces,
            &self.depth_capture,
            display_view,
            (width, height),
        );
        encoder.copy_texture_to_buffer(
            output.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &targets.readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(targets.padded_bytes_per_row),
                    rows_per_image: Some(height),
                },
            },
            targets.color.size(),
        );
        self.context.queue.submit([encoder.finish()]);
        #[cfg(target_os = "emscripten")]
        {
            let (sender, receiver) = mpsc::sync_channel(1);
            targets
                .readback
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    let _ = sender.send(result.map_err(|error| error.to_string()));
                });
            self.pending_readback = Some(PendingViewportReadback { receiver });
            Ok(None)
        }
        #[cfg(not(target_os = "emscripten"))]
        {
            let rgba8 = read_viewport_target(&self.context.device, targets)?;
            Ok(Some(self.completed_frame(width, height, rgba8)))
        }
    }

    fn completed_frame(&mut self, width: u32, height: u32, rgba8: Vec<u8>) -> RenderedFrame {
        self.stats.frame_count = self.stats.frame_count.saturating_add(1);
        RenderedFrame {
            width,
            height,
            rgba8,
            adapter: self.context.diagnostics.clone(),
            labels: vec![
                "rustic-viewport-main-pass".to_owned(),
                "rustic-viewport-solid-pipeline".to_owned(),
                "rustic-viewport-grid-pipeline".to_owned(),
            ],
        }
    }

    fn ensure_targets(&mut self, width: u32, height: u32) {
        if self
            .targets
            .as_ref()
            .is_some_and(|target| target.width == width && target.height == height)
        {
            return;
        }
        let device = &self.context.device;
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let color = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rustic-viewport-color"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: VIEWPORT_COLOR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        // Resolve into the single-sample color texture used by CPU readback.
        let multisample_color = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rustic-viewport-msaa-color"),
            size,
            mip_level_count: 1,
            sample_count: VIEWPORT_SAMPLE_COUNT,
            dimension: wgpu::TextureDimension::D2,
            format: VIEWPORT_COLOR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rustic-viewport-depth"),
            size,
            mip_level_count: 1,
            sample_count: VIEWPORT_SAMPLE_COUNT,
            dimension: wgpu::TextureDimension::D2,
            format: VIEWPORT_DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let padded_bytes_per_row = align_to(width * 4, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rustic-viewport-readback"),
            size: u64::from(padded_bytes_per_row) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        self.targets = Some(ViewportTargets {
            width,
            height,
            color_view: color.create_view(&wgpu::TextureViewDescriptor::default()),
            multisample_color_view: multisample_color
                .create_view(&wgpu::TextureViewDescriptor::default()),
            depth_view: depth.create_view(&wgpu::TextureViewDescriptor::default()),
            color,
            readback,
            padded_bytes_per_row,
        });
        self.stats.target_generations = self.stats.target_generations.saturating_add(1);
    }

    fn ensure_mesh(&mut self, mesh: &ViewportMesh, triangles: bool) -> Result<(), RendererError> {
        if self
            .meshes
            .get(&mesh.mesh_key)
            .is_some_and(|cached| std::sync::Arc::ptr_eq(&cached.geometry, &mesh.geometry))
        {
            return Ok(());
        }
        if triangles {
            validate_viewport_geometry(&mesh.geometry)?;
        }
        let digest = viewport_mesh_digest(&mesh.geometry.vertices, &mesh.geometry.indices);
        if let Some(cached) = self.meshes.get_mut(&mesh.mesh_key)
            && cached.digest == digest
        {
            cached.geometry = mesh.geometry.clone();
            return Ok(());
        }
        let index_count = u32::try_from(mesh.geometry.indices.len())
            .map_err(|_| RendererError::InvalidMesh("index count exceeds u32".to_owned()))?;
        let vertices = self
            .context
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("rustic-viewport-mesh-vertices"),
                contents: &viewport_vertex_bytes(&mesh.geometry.vertices),
                usage: wgpu::BufferUsages::VERTEX,
            });
        let indices = self
            .context
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("rustic-viewport-mesh-indices"),
                contents: &u32_bytes(&mesh.geometry.indices),
                usage: wgpu::BufferUsages::INDEX,
            });
        self.meshes.insert(
            mesh.mesh_key,
            CachedViewportMesh {
                geometry: mesh.geometry.clone(),
                bounds: GeometryBounds::new(&mesh.geometry.vertices),
                digest,
                vertices,
                indices,
                index_count,
            },
        );
        self.stats.mesh_uploads = self.stats.mesh_uploads.saturating_add(1);
        Ok(())
    }

    // Mesa software Vulkan can rasterize clipped long lines as screen-filling
    // triangles. Use explicit narrow world-space ribbons on that backend.
    fn grid_ribbons(&self) -> bool {
        let d = &self.context.diagnostics;
        d.backend == RendererBackend::Vulkan && d.adapter_name.to_lowercase().contains("llvmpipe")
    }

    fn ensure_grid(
        &mut self,
        scene: &ViewportScene,
        width: u32,
        height: u32,
    ) -> Result<(), RendererError> {
        let positions = scene.grid_vertices.as_slice();
        if positions.is_empty() {
            self.grid = None;
            self.ensure_instance((u64::MAX, 0));
            return Ok(());
        }
        let ribbons;
        let positions = if self.grid_ribbons() {
            // Software Vulkan can leave streaks rasterizing long grid lines.
            // Keep the ribbon camera-facing and a constant width in pixels.
            let vp = glam::Mat4::from_cols_array(&scene.view_projection);
            let inverse = vp.inverse();
            let viewport_pixels = glam::UVec2::new(width, height).as_vec2();
            ribbons = positions
                .as_chunks::<2>()
                .0
                .iter()
                .flat_map(|line| {
                    let [a, b] = line.map(|p| vp * glam::Vec3::from_array(p).extend(1.0));
                    // Avoid dividing by w at the eye plane. GPU clipping still
                    // handles segments that straddle the near plane.
                    let delta = (b * a.w - a * b.w).truncate().truncate() * viewport_pixels;
                    let side = (delta.perp().normalize_or_zero() * 1.25 / viewport_pixels)
                        .extend(0.0)
                        .extend(0.0);
                    [
                        a - side * a.w,
                        b - side * b.w,
                        b + side * b.w,
                        a - side * a.w,
                        b + side * b.w,
                        a + side * a.w,
                    ]
                    .map(|p| {
                        let q = inverse * p;
                        (q.truncate() / q.w).to_array()
                    })
                })
                .collect::<Vec<_>>();
            ribbons.as_slice()
        } else {
            positions
        };
        let vertices: Vec<_> = positions
            .iter()
            .map(|position| ViewportVertex {
                uv: [0.0; 2],
                position: *position,
                normal: [0.0, 1.0, 0.0],
            })
            .collect();
        let indices: Vec<_> = (0..u32::try_from(vertices.len())
            .map_err(|_| RendererError::InvalidMesh("grid vertex count exceeds u32".to_owned()))?)
            .collect();
        let mesh = ViewportMesh {
            reflection: 0.0,
            double_sided: false,
            textures: engine_world::SurfaceTextures::default(),
            instance_key: u64::MAX,
            mesh_key: u64::MAX,
            geometry: crate::ViewportGeometry::new(vertices, indices),
            model: identity_matrix(),
            color: [0.28, 0.31, 0.35, 1.0],
            selected: false,
            highlight: None,
        };
        let digest = viewport_mesh_digest(&mesh.geometry.vertices, &mesh.geometry.indices);
        if self.grid.as_ref().is_none_or(|grid| grid.digest != digest) {
            let vertices =
                self.context
                    .device
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("rustic-viewport-grid-vertices"),
                        contents: &viewport_vertex_bytes(&mesh.geometry.vertices),
                        usage: wgpu::BufferUsages::VERTEX,
                    });
            let indices =
                self.context
                    .device
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("rustic-viewport-grid-indices"),
                        contents: &u32_bytes(&mesh.geometry.indices),
                        usage: wgpu::BufferUsages::INDEX,
                    });
            self.grid = Some(CachedViewportMesh {
                geometry: mesh.geometry.clone(),
                bounds: GeometryBounds::new(&mesh.geometry.vertices),
                digest,
                vertices,
                indices,
                index_count: u32::try_from(mesh.geometry.indices.len()).unwrap_or(u32::MAX),
            });
            self.stats.mesh_uploads = self.stats.mesh_uploads.saturating_add(1);
        }
        self.ensure_instance((u64::MAX, 0));
        Ok(())
    }

    fn ensure_guide(&mut self, guide: &ViewportGuide) -> Result<(), RendererError> {
        if !guide.vertices.len().is_multiple_of(2) {
            return Err(RendererError::InvalidMesh(
                "viewport guide must contain pairs of line vertices".to_owned(),
            ));
        }
        if guide
            .vertices
            .iter()
            .flatten()
            .chain(guide.color.iter())
            .any(|value| !value.is_finite())
        {
            return Err(RendererError::InvalidMesh(
                "viewport guide contains non-finite values".to_owned(),
            ));
        }
        let vertices = guide
            .vertices
            .iter()
            .map(|position| ViewportVertex {
                uv: [0.0; 2],
                position: *position,
                normal: [0.0, 1.0, 0.0],
            })
            .collect::<Vec<_>>();
        let indices = (0..u32::try_from(vertices.len()).map_err(|_| {
            RendererError::InvalidMesh("guide vertex count exceeds u32".to_owned())
        })?)
            .collect::<Vec<_>>();
        let mesh = ViewportMesh {
            reflection: 0.0,
            double_sided: false,
            textures: engine_world::SurfaceTextures::default(),
            instance_key: guide.key,
            mesh_key: guide.key,
            geometry: crate::ViewportGeometry::new(vertices, indices),
            model: identity_matrix(),
            color: guide.color,
            selected: false,
            highlight: None,
        };
        self.ensure_mesh(&mesh, false)
    }

    fn prepare_shadows(&mut self, scene: &ViewportScene) -> Result<(), RendererError> {
        for mesh in &scene.meshes {
            validate_viewport_mesh(mesh)?;
            self.ensure_mesh(mesh, true)?;
        }
        let casters: Vec<_> = scene
            .meshes
            .iter()
            .filter(|mesh| mesh.textures.cast_shadows)
            .take(shadows::MAX_CASTERS)
            .collect();
        let values: Vec<_> = casters
            .iter()
            .map(|mesh| {
                self.instance_values(
                    mesh.instance_key,
                    mesh.model,
                    mesh.color,
                    false,
                    scene,
                    Some(mesh),
                )
            })
            .collect();
        let meshes: Vec<_> = casters
            .into_iter()
            .zip(&values)
            .filter_map(|(mesh, values)| {
                self.meshes
                    .get(&mesh.mesh_key)
                    .map(|gpu| shadows::ShadowMesh {
                        instance_key: mesh.instance_key,
                        vertices: &gpu.vertices,
                        indices: &gpu.indices,
                        index_count: gpu.index_count,
                        model: glam::Mat4::from_cols_array(&mesh.model),
                        bounds: (!mesh_can_deform(mesh)).then_some(gpu.bounds),
                        uniform_values: values,
                        material: self.surfaces.group(&mesh.textures),
                    })
            })
            .collect();
        self.shadows.prepare(
            &self.context.device,
            &self.context.queue,
            scene,
            &meshes,
            &self.bind_layout,
            &self.lighting_uniform,
        )?;
        if self.shadows.stats().maps == 0 {
            return Ok(());
        }
        let mut encoder =
            self.context
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("world-space-shadow-maps"),
                });
        self.shadows.encode(&mut encoder, &meshes);
        self.context.queue.submit([encoder.finish()]);
        Ok(())
    }
    fn ensure_instance(&mut self, key: (u64, u32)) {
        self.instances.entry(key).or_insert_with(|| {
            let uniform = self.context.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("rustic-viewport-instance-uniform"),
                size: 832,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group = self
                .context
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("rustic-viewport-instance-bind-group"),
                    layout: &self.bind_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: self.lighting_uniform.as_entire_binding(),
                        },
                    ],
                });
            CachedViewportInstance {
                values: Vec::new(),
                uniform,
                bind_group,
            }
        });
    }

    #[allow(
        clippy::too_many_lines,
        reason = "scene lights and effect modifiers share one explicit uniform layout"
    )]
    fn instance_values(
        &self,
        key: u64,
        model: [f32; 16],
        color: [f32; 4],
        unlit: bool,
        scene: &ViewportScene,
        mesh: Option<&ViewportMesh>,
    ) -> Vec<f32> {
        let modifier = mesh.and_then(|mesh| {
            self.effect_frame
                .surfaces
                .iter()
                .find(|m| material::surface_matches(m, mesh))
        });
        let decal = self
            .effect_frame
            .decals
            .iter()
            .find(|d| decals::key(d.entity) == key);
        let mut values = Vec::with_capacity(208);
        let transform = glam::Mat4::from_cols_array(&model);
        values.extend(
            (glam::Mat4::from_cols_array(&scene.view_projection) * transform).to_cols_array(),
        );
        values.extend(model);
        values.extend(color);
        values.extend(transform.inverse().transpose().to_cols_array());
        values.extend([
            if unlit {
                0.0
            } else {
                f32::from(u8::try_from(scene.lights.len().min(32)).unwrap_or(32))
            },
            if unlit { 1.0 } else { 0.0 },
            if mesh.is_none_or(|m| m.textures.receive_shadows) {
                1.0
            } else {
                0.0
            },
            mesh.map_or(0.0, |m| m.reflection),
        ]);
        if let Some(modifier) = modifier {
            values.extend([
                modifier.dissolve,
                modifier.edge_width,
                0.0,
                if modifier.is_dissolve {
                    0.
                } else {
                    modifier.emission
                },
            ]);
            values.extend(modifier.edge_color);
            values.push(modifier.emission);
        } else if let Some(decal) = decal {
            values.extend([
                0.0,
                decal.edge_fade,
                1.0,
                (decal.appearance.emission - 1.).max(0.),
            ]);
            values.extend([0.0, 0.0, decal.roughness, decal.metallic]);
        } else {
            values.extend([0.0; 8]);
        }
        let blends = self.reflections.blends_for_mesh(key);
        for index in 0..4 {
            if let Some(blend) = blends.get(index) {
                values.extend(blend.probe.capture_position.to_array());
                values.push(blend.weight);
            } else {
                values.extend([0.; 4]);
            }
        }
        for index in 0..4 {
            if let Some(blend) = blends.get(index) {
                values.extend(blend.probe.dimensions);
                values.push(blend.mip_count);
            } else {
                values.extend([0.; 4]);
            }
        }
        for index in 0..4 {
            if let Some(blend) = blends.get(index) {
                values.extend([
                    if blend.probe.parallax_correction {
                        1.
                    } else {
                        0.
                    },
                    match blend.probe.shape {
                        engine_world::effects::VolumeShape::Sphere => 1.,
                        engine_world::effects::VolumeShape::Cylinder => 2.,
                        engine_world::effects::VolumeShape::Plane => 3.,
                        engine_world::effects::VolumeShape::Box => 0.,
                    },
                    blend.probe.blend_distance,
                    0.,
                ]);
            } else {
                values.extend([0.; 4]);
            }
        }
        for index in 0..4 {
            values.extend(
                blends
                    .get(index)
                    .map_or(glam::Mat4::IDENTITY, |b| b.probe.inverse_transform)
                    .to_cols_array(),
            );
        }
        if let Some(modifier) = modifier {
            values.extend([modifier.uv_rotation, modifier.dissolve_noise_scale, 0., 0.]);
        } else {
            values.extend([0., 24., 0., 0.]);
        }
        if let Some(modifier) = modifier {
            values.extend(modifier.uv_scale);
            values.extend(modifier.uv_offset);
        } else {
            values.extend([1., 1., 0., 0.]);
        }
        values.extend(modifier.zip(mesh).map_or([0.; 4], |(m, mesh)| {
            material::effect_direction(mesh, m.direction)
        }));
        if let Some(m) = modifier {
            values.extend([
                if m.noise_texture.is_some() { 1. } else { 0. },
                if m.mask_texture.is_some() { 1. } else { 0. },
                if m.distortion_texture.is_some() {
                    1.
                } else {
                    0.
                },
                m.distortion_strength,
            ]);
            values.extend(m.color);
            values.extend([if m.is_dissolve { 1. } else { 0. }, m.phase, 0., 0.]);
        } else {
            values.extend([0.; 4]);
            values.extend([1.; 4]);
            values.extend([0.; 4]);
        }
        let wind = mesh.map_or(glam::Vec3::ZERO, |mesh| {
            engine_world::effects::sample_render_wind(
                &self.effect_frame.wind_zones,
                glam::Mat4::from_cols_array(&model).w_axis.truncate(),
                self.effect_frame.post.time,
                mesh.textures.visibility_layers,
            ) * mesh.textures.wind_response.unwrap_or(0.)
        });
        values.extend(wind.to_array());
        let pulse = mesh
            .and_then(|m| m.textures.terrain_layer.checked_sub(1))
            .and_then(|slot| {
                scene.environment.terrain.as_ref().and_then(|t| {
                    t.palette
                        .get(usize::from(slot))
                        .map(|g| g.behavior.heat * (1.25 + (t.time * 3.).sin()))
                })
            });
        values.push(pulse.unwrap_or(0.));
        if let Some(decal) = decal {
            let direction = decal
                .transform
                .transform_vector3(glam::Vec3::Y)
                .normalize_or_zero();
            values[184..187].copy_from_slice(&direction.to_array());
            values[197] = decal.angle_fade;
        }
        values.extend(mesh.map_or([0.; 4], ViewportMesh::fill));
        values
    }
    fn write_lighting(&self, scene: &ViewportScene) {
        let mut data = viewport_lighting(scene);
        let env = &scene.environment;
        data.extend([
            env.rotation_degrees / 360. + self.sky.illumination[0][3],
            if env.enabled { env.scattering } else { 0. },
            if env.enabled && !env.sky_hidden {
                env.hdri_intensity * env.exposure.exp2()
            } else {
                0.
            },
            0.,
        ]);
        data.extend_from_slice(self.sky.illumination.as_flattened());
        terrain::reflection_geometry(scene, &mut data);
        self.context
            .queue
            .write_buffer(&self.lighting_uniform, 0, &f32_bytes(&data));
    }

    fn write_instance(
        &mut self,
        key: (u64, u32),
        model: [f32; 16],
        color: [f32; 4],
        unlit: bool,
        scene: &ViewportScene,
        mesh: Option<&ViewportMesh>,
    ) {
        let values = self.instance_values(key.0, model, color, unlit, scene, mesh);
        if let Some(instance) = self.instances.get_mut(&key)
            && instance.values != values
        {
            self.context
                .queue
                .write_buffer(&instance.uniform, 0, &f32_bytes(&values));
            instance.values = values;
        }
    }
}

fn viewport_lighting(scene: &ViewportScene) -> Vec<f32> {
    let mut values = Vec::with_capacity(536);
    for light in scene.lights.iter().take(32) {
        let transform = glam::Mat4::from_cols_array(&light.transform);
        let (_, rotation, position) = transform.to_scale_rotation_translation();
        let direction = rotation * glam::Vec3::Z;
        let kind = match light.kind {
            engine_world::LightKind::Directional => 0.0,
            engine_world::LightKind::Point => 1.0,
            engine_world::LightKind::Spot => 2.0,
        };
        values.extend([position.x, position.y, position.z, kind]);
        values.extend([direction.x, direction.y, direction.z, light.range]);
        values.extend([
            light.color[0],
            light.color[1],
            light.color[2],
            light.intensity,
        ]);
        values.extend([
            light.spot_outer_angle_radians.cos(),
            (light.spot_outer_angle_radians * 0.8).cos(),
            0.0,
            0.0,
        ]);
    }
    values.resize(512, 0.0);
    let fallback = engine_world::SceneEnvironment::default();
    let env = if scene.environment.enabled {
        &scene.environment
    } else {
        &fallback
    };
    values.extend(env.ambient_color);
    values.push(env.ambient_intensity);
    values.extend(env.sun_color);
    values.push(env.sun_intensity);
    values.extend(
        glam::Vec3::from_array(env.sun_direction)
            .normalize()
            .to_array(),
    );
    values.push(0.0);
    values.extend(env.haze_color);
    values.push(env.haze_density);
    values.extend(scene.camera_position);
    values.push(env.haze_start);
    values.extend(env.sky_color);
    values.push(0.0);
    values
}

fn srgb_channel_linear(value: f32) -> f32 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}
fn display_channel_radiance(value: f32) -> f32 {
    let value = value.clamp(0., 0.999);
    let linear = if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    };
    linear / (1. - linear).max(0.00001)
}
fn viewport_lighting_buffer(device: &wgpu::Device) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rustic-viewport-lighting"),
        size: 2144 + 16 + 512 * 16 + 16 + 64 * terrain::RAY_RECORDS as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn viewport_bind_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let uniform = |binding, visibility| wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("rustic-viewport-bind-layout"),
        entries: &[
            uniform(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
            uniform(1, wgpu::ShaderStages::FRAGMENT),
        ],
    })
}

#[derive(Clone, Copy)]
enum ViewportPass {
    Solid,
    DoubleSided,
    SelectionOutline,
    Lines,
}

impl ViewportPass {
    fn settings(
        self,
    ) -> (
        wgpu::PrimitiveTopology,
        Option<wgpu::Face>,
        wgpu::StencilState,
    ) {
        match self {
            ViewportPass::Solid | ViewportPass::DoubleSided => {
                let face = wgpu::StencilFaceState {
                    pass_op: wgpu::StencilOperation::Replace,
                    ..wgpu::StencilFaceState::IGNORE
                };
                (
                    wgpu::PrimitiveTopology::TriangleList,
                    if matches!(self, Self::DoubleSided) {
                        None
                    } else {
                        Some(wgpu::Face::Back)
                    },
                    wgpu::StencilState {
                        front: face,
                        back: face,
                        read_mask: 0xff,
                        write_mask: 0xff,
                    },
                )
            }
            ViewportPass::SelectionOutline => {
                let face = wgpu::StencilFaceState {
                    compare: wgpu::CompareFunction::NotEqual,
                    ..wgpu::StencilFaceState::IGNORE
                };
                (
                    wgpu::PrimitiveTopology::TriangleList,
                    Some(wgpu::Face::Front),
                    wgpu::StencilState {
                        front: face,
                        back: face,
                        read_mask: SELECTION_STENCIL,
                        write_mask: 0,
                    },
                )
            }
            ViewportPass::Lines => (
                wgpu::PrimitiveTopology::LineList,
                None,
                wgpu::StencilState::default(),
            ),
        }
    }
}

fn viewport_pipeline(
    device: &wgpu::Device,
    bind_layout: &wgpu::BindGroupLayout,
    surface_layout: &wgpu::BindGroupLayout,
    probe_layout: &wgpu::BindGroupLayout,
    shadow_layout: &wgpu::BindGroupLayout,
    pass: ViewportPass,
    label: &'static str,
) -> wgpu::RenderPipeline {
    let (topology, cull_mode, stencil) = pass.settings();
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("rustic-viewport-wgsl"),
        source: wgpu::ShaderSource::Wgsl(VIEWPORT_SHADER.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("rustic-viewport-pipeline-layout"),
        bind_group_layouts: &[
            Some(bind_layout),
            Some(surface_layout),
            Some(probe_layout),
            Some(shadow_layout),
        ],
        immediate_size: 0,
    });
    let attributes = [
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x3,
            offset: 0,
            shader_location: 0,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x3,
            offset: 12,
            shader_location: 1,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x2,
            offset: 24,
            shader_location: 2,
        },
    ];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: 32,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &attributes,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology,
            // Engine primitive meshes use clockwise winding when viewed from the
            // side their normals point toward. Match that convention so the
            // exterior is front-facing and back-face culling hides interiors.
            front_face: wgpu::FrontFace::Cw,
            cull_mode,
            ..wgpu::PrimitiveState::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: VIEWPORT_DEPTH_FORMAT,
            depth_write_enabled: Some(!matches!(pass, ViewportPass::SelectionOutline)),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil,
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

fn validate_viewport_geometry(geometry: &ViewportGeometry) -> Result<(), RendererError> {
    if geometry.vertices.is_empty()
        || geometry.indices.is_empty()
        || !geometry.indices.len().is_multiple_of(3)
    {
        return Err(RendererError::InvalidMesh(
            "viewport mesh must contain triangles".to_owned(),
        ));
    }
    if geometry
        .indices
        .iter()
        .any(|index| *index as usize >= geometry.vertices.len())
    {
        return Err(RendererError::InvalidMesh(
            "viewport index is out of bounds".to_owned(),
        ));
    }
    if geometry
        .vertices
        .iter()
        .flat_map(|vertex| {
            vertex
                .position
                .into_iter()
                .chain(vertex.normal)
                .chain(vertex.uv)
        })
        .any(|value| !value.is_finite())
    {
        return Err(RendererError::InvalidMesh(
            "viewport mesh contains non-finite geometry".to_owned(),
        ));
    }
    Ok(())
}

fn validate_viewport_mesh(mesh: &ViewportMesh) -> Result<(), RendererError> {
    if mesh
        .model
        .into_iter()
        .chain(mesh.color)
        .any(|value| !value.is_finite())
    {
        return Err(RendererError::InvalidMesh(
            "viewport mesh contains non-finite values".to_owned(),
        ));
    }
    Ok(())
}

fn viewport_vertex_bytes(vertices: &[ViewportVertex]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(vertices.len() * 32);
    for vertex in vertices {
        for value in vertex
            .position
            .into_iter()
            .chain(vertex.normal)
            .chain(vertex.uv)
        {
            bytes.extend_from_slice(&value.to_ne_bytes());
        }
    }
    bytes
}

fn viewport_mesh_digest(vertices: &[ViewportVertex], indices: &[u32]) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update(viewport_vertex_bytes(vertices));
    digest.update(u32_bytes(indices));
    digest.finalize().into()
}

#[cfg(not(target_os = "emscripten"))]
fn read_viewport_target(
    device: &wgpu::Device,
    targets: &ViewportTargets,
) -> Result<Vec<u8>, RendererError> {
    let slice = targets.readback.slice(..);
    let (sender, receiver) = mpsc::sync_channel(1);
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result.map_err(|error| error.to_string()));
    });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        })
        .map_err(|error| RendererError::Gpu(error.to_string()))?;
    receiver
        .recv_timeout(Duration::from_secs(10))
        .map_err(|error| RendererError::Gpu(error.to_string()))?
        .map_err(RendererError::Gpu)?;
    mapped_viewport_pixels(targets)
}

fn mapped_viewport_pixels(targets: &ViewportTargets) -> Result<Vec<u8>, RendererError> {
    let slice = targets.readback.slice(..);
    let mapped = slice
        .get_mapped_range()
        .map_err(|error| RendererError::Gpu(error.to_string()))?;
    let row_bytes = targets.width as usize * 4;
    let mut rgba = Vec::with_capacity(row_bytes * targets.height as usize);
    for row in mapped.chunks_exact(targets.padded_bytes_per_row as usize) {
        rgba.extend_from_slice(&row[..row_bytes]);
    }
    drop(mapped);
    targets.readback.unmap();
    Ok(rgba)
}

#[allow(
    clippy::cast_precision_loss,
    reason = "viewport extents are bounded by GPU texture limits and mapped to float screen coordinates"
)]
fn selection_outline_model(
    mesh: &ViewportMesh,
    view_projection: [f32; 16],
    width: u32,
    height: u32,
) -> [f32; 16] {
    selection_outline_model_with_width(
        mesh,
        view_projection,
        width,
        height,
        SELECTION_OUTLINE_WIDTH_PIXELS,
    )
}
#[allow(
    clippy::cast_precision_loss,
    reason = "viewport extents are bounded by GPU texture limits"
)]
fn selection_outline_model_with_width(
    mesh: &ViewportMesh,
    view_projection: [f32; 16],
    width: u32,
    height: u32,
    padding: f32,
) -> [f32; 16] {
    let mut minimum = glam::Vec3::splat(f32::INFINITY);
    let mut maximum = glam::Vec3::splat(f32::NEG_INFINITY);
    for vertex in &mesh.geometry.vertices {
        let point = glam::Vec3::from_array(vertex.position);
        minimum = minimum.min(point);
        maximum = maximum.max(point);
    }
    let half_extents = (maximum - minimum) * 0.5;
    let pivot = minimum + half_extents;
    let model = glam::Mat4::from_cols_array(&mesh.model);
    let view_projection = glam::Mat4::from_cols_array(&view_projection);
    let center = view_projection * model * pivot.extend(1.0);
    if !center.is_finite() || center.w.abs() <= f32::EPSILON {
        return mesh.model;
    }

    // Measure camera-plane pixels per world unit, not the projection of each
    // object axis. An axis facing the camera projects to zero even when the
    // object is large; dividing by that projection can inflate the shell until
    // it crosses the camera and fills the viewport.
    let pixels_per_world_unit = (view_projection.row(0).truncate().length() * width as f32)
        .max(view_projection.row(1).truncate().length() * height as f32)
        * 0.5
        / center.w.abs();
    if !pixels_per_world_unit.is_finite() || pixels_per_world_unit <= f32::EPSILON {
        return mesh.model;
    }
    let world_padding = padding.clamp(0.0, 64.0) / pixels_per_world_unit;
    let mut outline_scale = glam::Vec3::ONE;
    for axis in 0..3 {
        let world_radius = half_extents[axis] * model.col(axis).truncate().length();
        if world_radius > f32::EPSILON {
            outline_scale[axis] += world_padding / world_radius;
        }
    }
    (model
        * glam::Mat4::from_scale_rotation_translation(
            outline_scale,
            glam::Quat::IDENTITY,
            pivot - outline_scale * pivot,
        ))
    .to_cols_array()
}

#[allow(
    clippy::too_many_lines,
    reason = "the first-frame backend keeps one labeled render transaction together for auditability"
)]
fn render_with_context(
    context: &BackendContext,
    width: u32,
    height: u32,
    mesh: &TexturedMesh,
) -> Result<RenderedFrame, RendererError> {
    let index_count = u32::try_from(mesh.indices.len())
        .map_err(|_| RendererError::InvalidMesh("index count exceeds u32".to_owned()))?;
    let device = &context.device;
    let queue = &context.queue;
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("rustic-m2-textured-mesh-wgsl"),
        source: wgpu::ShaderSource::Wgsl(MESH_SHADER.into()),
    });

    let uniform_bytes = f32_bytes(&mesh.model_view_projection);
    let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("rustic-m2-camera-transform"),
        contents: &uniform_bytes,
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("rustic-m2-source-texture"),
        size: wgpu::Extent3d {
            width: mesh.texture_width,
            height: mesh.texture_height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        texture.as_image_copy(),
        &mesh.texture_rgba8,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(mesh.texture_width * 4),
            rows_per_image: Some(mesh.texture_height),
        },
        texture.size(),
    );
    let texture_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("rustic-m2-linear-sampler"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    });

    let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("rustic-m2-bind-layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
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
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("rustic-m2-bind-group"),
        layout: &bind_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&texture_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("rustic-m2-pipeline-layout"),
        bind_group_layouts: &[Some(&bind_layout)],
        immediate_size: 0,
    });
    let vertex_attributes = [
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x3,
            offset: 0,
            shader_location: 0,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x2,
            offset: 12,
            shader_location: 1,
        },
    ];
    let vertex_layout = wgpu::VertexBufferLayout {
        array_stride: 20,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &vertex_attributes,
    };
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("rustic-m2-textured-depth-pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(vertex_layout)],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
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

    let vertex_bytes = vertex_bytes(&mesh.vertices);
    let index_bytes = u32_bytes(&mesh.indices);
    let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("rustic-m2-vertices"),
        contents: &vertex_bytes,
        usage: wgpu::BufferUsages::VERTEX,
    });
    let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("rustic-m2-indices"),
        contents: &index_bytes,
        usage: wgpu::BufferUsages::INDEX,
    });

    let color = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("rustic-m2-offscreen-color"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let depth = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("rustic-m2-offscreen-depth"),
        size: color.size(),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let color_view = color.create_view(&wgpu::TextureViewDescriptor::default());
    let depth_view = depth.create_view(&wgpu::TextureViewDescriptor::default());

    let unpadded_bytes_per_row = width.saturating_mul(4);
    let padded_bytes_per_row = align_to(unpadded_bytes_per_row, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let readback_size = u64::from(padded_bytes_per_row).saturating_mul(u64::from(height));
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rustic-m2-readback"),
        size: readback_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("rustic-m2-command-encoder"),
    });
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("rustic-m2-main-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.035,
                        g: 0.045,
                        b: 0.065,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            occlusion_query_set: None,
            timestamp_writes: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.set_vertex_buffer(0, vertex_buffer.slice(..));
        pass.set_index_buffer(index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..index_count, 0, 0..1);
    }
    encoder.copy_texture_to_buffer(
        color.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bytes_per_row),
                rows_per_image: Some(height),
            },
        },
        color.size(),
    );
    queue.submit([encoder.finish()]);

    let slice = readback.slice(..);
    let (sender, receiver) = mpsc::sync_channel(1);
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result.map_err(|error| error.to_string()));
    });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        })
        .map_err(|error| RendererError::Gpu(error.to_string()))?;
    receiver
        .recv_timeout(Duration::from_secs(10))
        .map_err(|error| RendererError::Gpu(error.to_string()))?
        .map_err(RendererError::Gpu)?;
    let mapped = slice
        .get_mapped_range()
        .map_err(|error| RendererError::Gpu(error.to_string()))?;
    let mut rgba8 = Vec::with_capacity(width as usize * height as usize * 4);
    for row in mapped.chunks_exact(padded_bytes_per_row as usize) {
        rgba8.extend_from_slice(&row[..unpadded_bytes_per_row as usize]);
    }
    drop(mapped);
    readback.unmap();

    Ok(RenderedFrame {
        width,
        height,
        rgba8,
        adapter: context.diagnostics.clone(),
        labels: vec![
            "rustic-m2-command-encoder".to_owned(),
            "rustic-m2-main-pass".to_owned(),
            "rustic-m2-textured-depth-pipeline".to_owned(),
        ],
    })
}

#[cfg(not(target_os = "emscripten"))]
struct SurfaceGeometry {
    vertices: Vec<MeshVertex>,
    indices: Vec<u32>,
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
}

#[cfg(not(target_os = "emscripten"))]
impl SurfaceGeometry {
    fn new(device: &wgpu::Device, mesh: &TexturedMesh) -> Self {
        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("rustic-m2-surface-vertices"),
            contents: &vertex_bytes(&mesh.vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("rustic-m2-surface-indices"),
            contents: &u32_bytes(&mesh.indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        Self {
            vertices: mesh.vertices.clone(),
            indices: mesh.indices.clone(),
            vertex_buffer,
            index_buffer,
        }
    }
}

#[cfg(not(target_os = "emscripten"))]
struct SurfaceMeshRenderer {
    geometry: Option<SurfaceGeometry>,
    pipeline: wgpu::RenderPipeline,
    bind_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    uniform: wgpu::Buffer,
    source: Option<(wgpu::Texture, wgpu::BindGroup)>,
    depth: Option<([u32; 2], wgpu::TextureView)>,
}

#[cfg(not(target_os = "emscripten"))]
impl SurfaceMeshRenderer {
    #[allow(
        clippy::too_many_lines,
        reason = "the presentation pipeline and bind layout are initialized together"
    )]
    fn new(device: &wgpu::Device, color_format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rustic-m2-surface-textured-mesh-wgsl"),
            source: wgpu::ShaderSource::Wgsl(MESH_SHADER.into()),
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rustic-m2-surface-linear-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rustic-m2-surface-bind-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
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
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rustic-m2-surface-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });
        let vertex_attributes = [
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x3,
                offset: 0,
                shader_location: 0,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 12,
                shader_location: 1,
            },
        ];
        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: 20,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &vertex_attributes,
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rustic-m2-surface-textured-depth-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(vertex_layout)],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rustic-m2-surface-camera-transform"),
            size: 64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            pipeline,
            bind_layout,
            sampler,
            uniform,
            geometry: None,
            source: None,
            depth: None,
        }
    }

    fn prepare_source(&mut self, device: &wgpu::Device, mesh: &TexturedMesh) {
        if self.source.as_ref().is_some_and(|(texture, _)| {
            texture.width() == mesh.texture_width && texture.height() == mesh.texture_height
        }) {
            return;
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rustic-m2-surface-source-texture"),
            size: wgpu::Extent3d {
                width: mesh.texture_width,
                height: mesh.texture_height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let texture_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rustic-m2-surface-bind-group"),
            layout: &self.bind_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&texture_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        self.source = Some((texture, bind_group));
    }

    fn prepare_depth(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if self
            .depth
            .as_ref()
            .is_some_and(|(size, _)| *size == [width, height])
        {
            return;
        }
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rustic-m2-surface-depth"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth.create_view(&wgpu::TextureViewDescriptor::default());
        self.depth = Some(([width, height], depth_view));
    }

    fn encode(
        &mut self,
        context: &BackendContext,
        width: u32,
        height: u32,
        color_view: &wgpu::TextureView,
        mesh: &TexturedMesh,
    ) -> Result<wgpu::CommandBuffer, RendererError> {
        let index_count = u32::try_from(mesh.indices.len())
            .map_err(|_| RendererError::InvalidMesh("index count exceeds u32".to_owned()))?;
        let device = &context.device;
        let queue = &context.queue;
        self.prepare_source(device, mesh);
        self.prepare_depth(device, width, height);
        let (texture, bind_group) = self.source.as_ref().expect("surface source was prepared");
        let (_, depth_view) = self.depth.as_ref().expect("surface depth was prepared");
        queue.write_buffer(&self.uniform, 0, &f32_bytes(&mesh.model_view_projection));
        queue.write_texture(
            texture.as_image_copy(),
            &mesh.texture_rgba8,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(mesh.texture_width * 4),
                rows_per_image: Some(mesh.texture_height),
            },
            texture.size(),
        );
        // Desktop game frames change the texture and camera, not the display quad.
        if self.geometry.as_ref().is_some_and(|geometry| {
            geometry.vertices != mesh.vertices || geometry.indices != mesh.indices
        }) {
            self.geometry = None;
        }
        let geometry = self
            .geometry
            .get_or_insert_with(|| SurfaceGeometry::new(device, mesh));
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("rustic-m2-surface-command-encoder"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rustic-m2-surface-main-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.035,
                            g: 0.045,
                            b: 0.065,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, bind_group, &[]);
            pass.set_vertex_buffer(0, geometry.vertex_buffer.slice(..));
            pass.set_index_buffer(geometry.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..index_count, 0, 0..1);
        }
        Ok(encoder.finish())
    }
}

const fn identity_matrix() -> [f32; 16] {
    [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]
}

fn align_to(value: u32, alignment: u32) -> u32 {
    value.div_ceil(alignment).saturating_mul(alignment)
}

fn vertex_bytes(vertices: &[MeshVertex]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(vertices.len() * 20);
    for vertex in vertices {
        for value in vertex.position.into_iter().chain(vertex.uv) {
            bytes.extend_from_slice(&value.to_ne_bytes());
        }
    }
    bytes
}

fn f32_bytes(values: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(std::mem::size_of_val(values));
    for value in values {
        bytes.extend_from_slice(&value.to_ne_bytes());
    }
    bytes
}

fn u32_bytes(values: &[u32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(std::mem::size_of_val(values));
    for value in values {
        bytes.extend_from_slice(&value.to_ne_bytes());
    }
    bytes
}

/// Surface-state helper used by the native editor seam without exposing a wgpu surface.
pub fn update_surface_lifecycle(
    lifecycle: &mut SurfaceLifecycle,
    width: u32,
    height: u32,
    scale_factor: f64,
) {
    lifecycle.configure(width, height, scale_factor);
}

#[cfg(test)]
#[allow(
    clippy::float_cmp,
    reason = "tests compare exact round trips and deterministic values"
)]
mod tests {
    use super::*;

    #[test]
    fn viewport_lighting_shader_is_valid() {
        validate_and_reflect_wgsl(VIEWPORT_SHADER).unwrap();
    }

    #[test]
    #[ignore = "requires a physical or software graphics adapter"]
    fn double_sided_renders_and_lights_back_faces_when_toggled() {
        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        let mut scene = ViewportScene {
            default_sky: false,
            environment: engine_world::SceneEnvironment {
                enabled: true,
                sky_color: [0.0; 3],
                ambient_intensity: 0.0,
                sun_direction: [0.0, 0.0, -1.0],
                sun_color: [1.0; 3],
                sun_intensity: 1.0,
                ..engine_world::SceneEnvironment::default()
            },
            camera_position: [0.0, 0.0, -1.0],
            view_projection: identity_matrix(),
            meshes: vec![ViewportMesh {
                reflection: 0.0,
                double_sided: false,
                textures: engine_world::SurfaceTextures::default(),
                instance_key: 1,
                mesh_key: 1,
                geometry: crate::ViewportGeometry::new(
                    [[-1.0, -1.0, 0.5], [1.0, -1.0, 0.5], [0.0, 1.0, 0.5]]
                        .map(|position| ViewportVertex {
                            uv: [0.0; 2],
                            position,
                            normal: [0.0, 0.0, -1.0],
                        })
                        .to_vec(),
                    vec![0, 2, 1],
                ),
                model: identity_matrix(),
                color: [1.0; 4],
                selected: false,
                highlight: None,
            }],
            lights: Vec::new(),
            guides: Vec::new(),
            grid_vertices: Vec::new(),
            clear_color: [0.0, 0.0, 0.0, 1.0],
        };
        let sample = |frame: &RenderedFrame| frame.rgba8[(32 * 65 + 32) * 4];
        let front = sample(&renderer.render(65, 65, &scene).unwrap().unwrap());
        assert!(front > 100);
        // Same surface viewed from its reverse winding, with the outward normal reversed.
        scene.meshes[0].mesh_key = 2;
        std::sync::Arc::make_mut(&mut scene.meshes[0].geometry).indices = vec![0, 1, 2];
        for vertex in &mut std::sync::Arc::make_mut(&mut scene.meshes[0].geometry).vertices {
            vertex.normal = [0.0, 0.0, 1.0];
        }
        assert_eq!(
            sample(&renderer.render(65, 65, &scene).unwrap().unwrap()),
            0
        );
        scene.meshes[0].double_sided = true;
        assert_eq!(
            sample(&renderer.render(65, 65, &scene).unwrap().unwrap()),
            front
        );
        scene.meshes[0].double_sided = false;
        assert_eq!(
            sample(&renderer.render(65, 65, &scene).unwrap().unwrap()),
            0
        );
    }

    #[test]
    #[ignore = "requires a physical or software graphics adapter"]
    fn lighting_preserves_shadow_detail_and_highlight_gradation() {
        use engine_world::{EntityId, LightKind, RenderLight};
        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        let mut scene = ViewportScene {
            default_sky: false,
            environment: engine_world::SceneEnvironment::default(),
            camera_position: [0.0; 3],
            view_projection: identity_matrix(),
            meshes: vec![ViewportMesh {
                reflection: 0.0,
                double_sided: false,
                textures: engine_world::SurfaceTextures::default(),
                instance_key: 1,
                mesh_key: 1,
                geometry: crate::ViewportGeometry::new(
                    [[-1.0, -1.0, 0.5], [1.0, -1.0, 0.5], [0.0, 1.0, 0.5]]
                        .map(|position| ViewportVertex {
                            uv: [0.0; 2],
                            position,
                            normal: [0.0, 0.0, -1.0],
                        })
                        .to_vec(),
                    vec![0, 2, 1],
                ),
                model: identity_matrix(),
                color: [1.0; 4],
                selected: false,
                highlight: None,
            }],
            lights: vec![RenderLight {
                entity: EntityId::new(),
                transform: identity_matrix(),
                kind: LightKind::Directional,
                color: [1.0; 3],
                intensity: 0.0,
                range: 10.0,
                spot_outer_angle_radians: 45.0_f32.to_radians(),
                casts_shadows: false,
            }],
            guides: Vec::new(),
            grid_vertices: Vec::new(),
            clear_color: [0.0, 0.0, 0.0, 1.0],
        };
        let sample = |frame: &RenderedFrame, x: usize, y: usize| frame.rgba8[(y * 65 + x) * 4];
        let ambient = renderer.render(65, 65, &scene).unwrap().unwrap();
        assert!((85..=95).contains(&sample(&ambient, 32, 32)));
        scene.lights[0].intensity = 2.0;
        let bright = renderer.render(65, 65, &scene).unwrap().unwrap();
        scene.lights[0].intensity = 4.0;
        let brighter = renderer.render(65, 65, &scene).unwrap().unwrap();
        assert!(sample(&brighter, 32, 32) > sample(&bright, 32, 32));
        assert!(
            sample(&brighter, 32, 32) < 250,
            "highlights must not clip to white"
        );
        // Uniform lighting on one flat face must not produce dark pixel blocks.
        for y in 24..40 {
            for x in 24..40 {
                assert_eq!(sample(&bright, x, y), sample(&bright, 32, 32));
            }
        }
        // Inspector and imported colors are linear; do not decode them a second time.
        scene.meshes[0].color = [0.5, 0.5, 0.5, 1.0];
        scene.lights[0].intensity = 1.0;
        let gray = renderer.render(65, 65, &scene).unwrap().unwrap();
        assert!((159..=165).contains(&sample(&gray, 32, 32)));
        // The environment sun uses the same display conversion as scene lights.
        scene.lights.clear();
        scene.meshes[0].color = [1.0; 4];
        scene.environment.enabled = true;
        scene.environment.sun_direction = [0.0, 0.0, -1.0];
        scene.environment.sun_color = [1.0; 3];
        scene.environment.sun_intensity = 2.0;
        let sun = renderer.render(65, 65, &scene).unwrap().unwrap();
        assert_eq!(sample(&sun, 32, 32), sample(&bright, 32, 32));
        scene.meshes[0].reflection = 1.;
        let reflective = renderer.render(65, 65, &scene).unwrap().unwrap();
        assert!(sample(&reflective, 32, 32) > sample(&sun, 32, 32));
        scene.meshes[0].reflection = 0.;
        // A fully hazed surface displays the linear inspector haze color as sRGB.
        scene.environment.haze_color = [0.25, 0.5, 0.75];
        scene.environment.haze_density = 100.0;
        let haze = renderer.render(65, 65, &scene).unwrap().unwrap();
        let center = (32 * 65 + 32) * 4;
        for (actual, expected) in haze.rgba8[center..center + 3].iter().zip([137, 188, 225]) {
            assert!(actual.abs_diff(expected) <= 1);
        }
    }

    #[test]
    #[ignore = "requires a physical or software graphics adapter"]
    fn local_lights_obey_inverse_square_falloff_and_range() {
        use engine_world::{EntityId, LightKind, RenderLight};
        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        let mut scene = ViewportScene {
            default_sky: false,
            environment: engine_world::SceneEnvironment::default(),
            camera_position: [0.0; 3],
            view_projection: identity_matrix(),
            meshes: vec![ViewportMesh {
                reflection: 0.0,
                double_sided: false,
                textures: engine_world::SurfaceTextures::default(),
                instance_key: 1,
                mesh_key: 1,
                geometry: crate::ViewportGeometry::new(
                    [[-1.0, -1.0, 0.5], [1.0, -1.0, 0.5], [0.0, 1.0, 0.5]]
                        .map(|position| ViewportVertex {
                            uv: [0.0; 2],
                            position,
                            normal: [0.0, 0.0, -1.0],
                        })
                        .to_vec(),
                    vec![0, 2, 1],
                ),
                model: identity_matrix(),
                color: [1.0; 4],
                selected: false,
                highlight: None,
            }],
            lights: vec![RenderLight {
                entity: EntityId::new(),
                transform: identity_matrix(),
                kind: LightKind::Point,
                color: [1.0; 3],
                intensity: 0.5,
                range: 100.0,
                spot_outer_angle_radians: 45.0_f32.to_radians(),
                casts_shadows: false,
            }],
            guides: Vec::new(),
            grid_vertices: Vec::new(),
            clear_color: [0.0, 0.0, 0.0, 1.0],
        };
        let mut sample = |kind, distance: f32, range, intensity, rotation| {
            scene.lights[0].kind = kind;
            scene.lights[0].range = range;
            scene.lights[0].intensity = intensity;
            scene.lights[0].transform = glam::Mat4::from_rotation_translation(
                rotation,
                glam::Vec3::new(0.0, 0.0, 0.5 - distance),
            )
            .to_cols_array();
            let frame = renderer.render(65, 65, &scene).unwrap().unwrap();
            // Recover linear irradiance before comparing physical falloff.
            let encoded = f32::from(frame.rgba8[(32 * 65 + 32) * 4]) / 255.0;
            let mapped = if encoded <= 0.04045 {
                encoded / 12.92
            } else {
                ((encoded + 0.055) / 1.055).powf(2.4)
            };
            255.0 * mapped / (1.0 - mapped)
        };
        let identity = glam::Quat::IDENTITY;
        let ambient = sample(LightKind::Point, 1.0, 100.0, 0.0, identity);
        for kind in [LightKind::Point, LightKind::Spot] {
            let near = sample(kind, 1.0, 100.0, 0.5, identity) - ambient;
            let far = sample(kind, 2.0, 100.0, 0.5, identity) - ambient;
            assert!((near / far - 4.0).abs() < 0.25, "{kind:?}: {near}/{far}");
            assert_eq!(sample(kind, 4.0, 4.0, 0.5, identity), ambient);
            assert_eq!(sample(kind, 5.0, 4.0, 0.5, identity), ambient);
            let inside = sample(kind, 3.9, 4.0, 0.5, identity);
            assert!(inside <= ambient + 1.0, "cutoff should fade smoothly");
            let capped = sample(kind, 0.1, 100.0, 0.001, identity);
            assert!((sample(kind, 0.05, 100.0, 0.001, identity) - capped).abs() <= 1.0);
        }
        assert_eq!(
            sample(LightKind::Directional, 1.0, 100.0, 0.5, identity),
            sample(LightKind::Directional, 2.0, 100.0, 0.5, identity)
        );
        assert_eq!(
            sample(
                LightKind::Spot,
                1.0,
                100.0,
                0.5,
                glam::Quat::from_rotation_y(std::f32::consts::PI)
            ),
            ambient
        );
    }

    #[test]
    fn imported_skin_uses_live_joint_pose_and_preserves_bind_transform() {
        let bytes =
            include_bytes!("../../engine-assets/tests/fixtures/skinned_animation.gltf").to_vec();
        let engine_assets::DerivedArtifact::Model(model) = engine_assets::ImporterRegistry::import(
            &engine_assets::ImportRequest::new("rig.gltf", bytes),
        )
        .unwrap() else {
            panic!("expected model");
        };
        let asset = engine_world::AssetId::new();
        let root = engine_world::EntitySnapshot {
            part_attributes: engine_world::PartAttributes {
                reflection: 0.0,
                double_sided: true,
                ..Default::default()
            },
            mesh: Some(engine_world::Mesh { asset }),
            ..Default::default()
        };
        let mut joint = engine_world::EntitySnapshot {
            name: Some("node_1".into()),
            parent: Some(root.id),
            ..Default::default()
        };
        joint.local_transform.translation.x = 1.;
        let mut world = engine_world::SceneWorld::new();
        world
            .apply_commands(&[
                engine_world::WorldCommand::Spawn(Box::new(root.clone())),
                engine_world::WorldCommand::Spawn(Box::new(joint.clone())),
            ])
            .unwrap();
        world.propagate_transforms();
        let models = std::collections::BTreeMap::from([(asset, model)]);
        let bind = game_scene_with_models(&world, 1., &models);
        assert!(bind.meshes.iter().all(|mesh| mesh.double_sided));
        assert_eq!(bind.meshes[0].geometry.vertices[0].position, [0., 0., 0.]);
        joint.local_transform.translation.x = 2.;
        world
            .apply_commands(&[engine_world::WorldCommand::SetLocalTransform {
                entity: joint.id,
                value: joint.local_transform,
            }])
            .unwrap();
        world.propagate_transforms();
        let posed = game_scene_with_models(&world, 1., &models);
        assert_eq!(posed.meshes[0].geometry.vertices[0].position, [1., 0., 0.]);
        assert_eq!(posed.meshes[0].mesh_key, bind.meshes[0].mesh_key);
        assert!(
            posed.meshes[0]
                .geometry
                .vertices
                .iter()
                .flat_map(|v| v.normal)
                .all(f32::is_finite)
        );
    }

    #[test]
    fn shader_reflection_is_deterministic_and_engine_owned() {
        let first = validate_and_reflect_wgsl(MESH_SHADER).unwrap();
        let second = validate_and_reflect_wgsl(MESH_SHADER).unwrap();
        assert_eq!(first, second);
        assert_eq!(
            first.entry_points,
            vec![
                ("fs_main".to_owned(), ShaderStage::Fragment),
                ("vs_main".to_owned(), ShaderStage::Vertex),
            ]
        );
        assert_eq!(first.vertex_locations, vec![0, 1]);
        assert_eq!(first.bindings.len(), 3);
    }

    #[test]
    fn invalid_wgsl_has_a_localized_diagnostic() {
        let error = validate_and_reflect_wgsl("@vertex fn broken(").unwrap_err();
        assert!(matches!(error, RendererError::Shader(_)));
        assert!(error.to_string().contains("shader validation failed"));
    }

    #[test]
    fn malformed_meshes_are_rejected_before_gpu_initialization() {
        let mut mesh = TexturedMesh::triangle();
        mesh.indices[2] = 99;
        assert!(matches!(
            render_offscreen(BackendRequest::Auto, 64, 64, &mesh),
            Err(RendererError::InvalidMesh(_))
        ));
    }

    #[test]
    fn backend_order_is_explicit_and_platform_stable() {
        let candidates = BackendRequest::Auto.candidates();
        assert!(!candidates.is_empty());
        if cfg!(target_os = "windows") {
            assert_eq!(
                candidates[0],
                (RendererBackend::Vulkan, wgpu::Backends::VULKAN, true)
            );
            assert_eq!(candidates[1].0, RendererBackend::Direct3D12);
            assert_eq!(candidates[2].0, RendererBackend::Vulkan);
            assert_eq!(candidates[3].0, RendererBackend::OpenGl);
            assert!(candidates[1..].iter().all(|candidate| !candidate.2));
        }
    }

    #[test]
    #[ignore = "requires a physical or software graphics adapter; run explicitly for M2 qualification"]
    fn renders_triangle_and_indexed_textured_mesh() {
        let triangle = render_offscreen(BackendRequest::Auto, 128, 128, &TexturedMesh::triangle())
            .expect("render triangle");
        let mesh = render_offscreen(
            BackendRequest::Auto,
            128,
            128,
            &TexturedMesh::checkerboard_quad(),
        )
        .expect("render textured mesh");
        eprintln!(
            "qualified adapter={} backend={:?}",
            mesh.adapter.adapter_name, mesh.adapter.backend
        );
        assert_eq!(triangle.rgba8.len(), 128 * 128 * 4);
        assert_eq!(mesh.rgba8.len(), 128 * 128 * 4);
        assert_ne!(triangle.digest_hex(), mesh.digest_hex());
        assert!(mesh.labels.iter().any(|label| label.contains("main-pass")));
    }

    #[test]
    #[ignore = "requires a physical or software graphics adapter"]
    #[allow(
        clippy::too_many_lines,
        reason = "one retained renderer compares sun, point and spot occlusion against matching unshadowed frames"
    )]
    fn world_space_shadows_obey_caster_and_receiver_flags_in_pixels() {
        let quad =
            |key: u64, x: f32, z: f32, size: f32, color: [f32; 4], casts: bool| ViewportMesh {
                reflection: 0.0,
                double_sided: false,
                instance_key: key,
                mesh_key: key,
                geometry: crate::ViewportGeometry::new(
                    [[-size, -size], [size, -size], [size, size], [-size, size]]
                        .into_iter()
                        .map(|p| ViewportVertex {
                            position: [p[0] + x, p[1], z],
                            normal: [0., 0., -1.],
                            uv: [0.; 2],
                        })
                        .collect(),
                    vec![0, 2, 1, 0, 3, 2],
                ),
                model: identity_matrix(),
                color,
                selected: false,
                highlight: None,
                textures: engine_world::SurfaceTextures {
                    cast_shadows: casts,
                    receive_shadows: key == 1,
                    ..Default::default()
                },
            };
        let env = engine_world::SceneEnvironment {
            enabled: true,
            sun_direction: glam::Vec3::new(-1., 0., -1.).normalize().to_array(),
            sun_color: [1.; 3],
            sun_intensity: 1.,
            ambient_color: [1.; 3],
            ambient_intensity: 0.03,
            haze_density: 0.,
            ..engine_world::SceneEnvironment::default()
        };
        let mut scene = ViewportScene {
            default_sky: false,
            environment: env,
            camera_position: [0., 0., -1.],
            view_projection: identity_matrix(),
            meshes: vec![
                quad(1, 0., 0.8, 0.9, [0.7, 0.7, 0.7, 1.], false),
                quad(2, -0.4, 0.3, 0.15, [0.1, 0.1, 0.1, 1.], false),
            ],
            lights: vec![],
            guides: vec![],
            grid_vertices: vec![],
            clear_color: [0., 0., 0., 1.],
        };
        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        let unshadowed = renderer.render(64, 64, &scene).unwrap().unwrap();
        scene.meshes[1].textures.cast_shadows = true;
        let shadowed = renderer.render(64, 64, &scene).unwrap().unwrap();
        let darker = unshadowed
            .rgba8
            .as_chunks::<4>()
            .0
            .iter()
            .zip(shadowed.rgba8.as_chunks::<4>().0)
            .filter(|(a, b)| a[0] > b[0].saturating_add(15))
            .count();
        assert!(
            darker > 10,
            "caster failed to darken receiver: {darker} pixels"
        );
        assert!(renderer.shadow_stats().caster_draws > 0);
        scene.meshes[0].textures.receive_shadows = false;
        let ignored = renderer.render(64, 64, &scene).unwrap().unwrap();
        assert_eq!(
            unshadowed.rgba8, ignored.rgba8,
            "receive_shadows=false must restore direct illumination"
        );
        scene.environment.sun_intensity = 0.;
        scene.meshes[0].textures.receive_shadows = true;
        for kind in [
            engine_world::LightKind::Point,
            engine_world::LightKind::Spot,
        ] {
            scene.meshes[1].textures.cast_shadows = false;
            scene.lights = vec![engine_world::RenderLight {
                entity: engine_world::EntityId::new(),
                transform: glam::Mat4::from_translation(glam::Vec3::new(-1., 0., -0.3))
                    .to_cols_array(),
                kind,
                color: [1.; 3],
                intensity: 3.,
                range: 10.,
                spot_outer_angle_radians: 1.1,
                casts_shadows: true,
            }];
            let baseline = renderer.render(64, 64, &scene).unwrap().unwrap();
            scene.meshes[1].textures.cast_shadows = true;
            let occluded = renderer.render(64, 64, &scene).unwrap().unwrap();
            let darker = baseline
                .rgba8
                .as_chunks::<4>()
                .0
                .iter()
                .zip(occluded.rgba8.as_chunks::<4>().0)
                .filter(|(a, b)| a[0] > b[0].saturating_add(15))
                .count();
            assert!(
                darker > 10,
                "{kind:?} shadow failed: {darker} darkened pixels"
            );
            let expected = if kind == engine_world::LightKind::Point {
                6
            } else {
                1
            };
            assert_eq!(
                renderer.shadow_stats().maps,
                expected,
                "point must render all six cube faces"
            );
            scene.lights[0].casts_shadows = false;
            let disabled = renderer.render(64, 64, &scene).unwrap().unwrap();
            assert_eq!(
                baseline.rgba8, disabled.rgba8,
                "{kind:?} cast-shadow flag must restore illumination"
            );
        }
    }

    #[test]
    #[ignore = "requires a graphics adapter; run explicitly for viewport qualification"]
    fn persistent_viewport_reuses_resources_resizes_and_depth_tests() {
        let vertices = vec![
            ViewportVertex {
                uv: [0.0; 2],
                position: [-0.8, -0.8, 0.0],
                normal: [0.0, 0.0, -1.0],
            },
            ViewportVertex {
                uv: [0.0; 2],
                position: [0.8, -0.8, 0.0],
                normal: [0.0, 0.0, -1.0],
            },
            ViewportVertex {
                uv: [0.0; 2],
                position: [0.0, 0.8, 0.0],
                normal: [0.0, 0.0, -1.0],
            },
        ];
        let mesh = |instance_key, mesh_key, z, color| ViewportMesh {
            reflection: 0.0,
            double_sided: false,
            textures: engine_world::SurfaceTextures::default(),
            instance_key,
            mesh_key,
            geometry: crate::ViewportGeometry::new(vertices.clone(), vec![0, 2, 1]),
            model: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, z, 1.0,
            ],
            color,
            selected: false,
            highlight: None,
        };
        let scene = ViewportScene {
            default_sky: false,
            environment: engine_world::SceneEnvironment::default(),
            camera_position: [0.0; 3],
            view_projection: identity_matrix(),
            meshes: vec![
                mesh(1, 1, 0.8, [0.0, 0.0, 1.0, 1.0]),
                mesh(2, 1, 0.2, [1.0, 0.0, 0.0, 1.0]),
            ],
            lights: Vec::new(),
            guides: Vec::new(),
            grid_vertices: Vec::new(),
            clear_color: [0.0, 0.0, 0.0, 1.0],
        };
        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        let first = renderer.render(64, 64, &scene).unwrap().unwrap();
        let first_stats = renderer.stats();
        let second = renderer.render(64, 64, &scene).unwrap().unwrap();
        let second_stats = renderer.stats();
        assert_eq!(first_stats.mesh_uploads, second_stats.mesh_uploads);
        assert_eq!(
            first_stats.target_generations,
            second_stats.target_generations
        );
        assert_eq!(second_stats.frame_count, first_stats.frame_count + 1);
        let center = (32 * 64 + 32) * 4;
        assert!(first.rgba8[center] > first.rgba8[center + 2]);
        // A flat triangle against black must have partially covered edge pixels.
        // Single-sample rendering produces only black or the full interior color.
        assert!(
            first
                .rgba8
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| { pixel[0] > 0 && pixel[0] < first.rgba8[center] })
        );
        assert_eq!(first.rgba8, second.rgba8);
        renderer.render(80, 64, &scene).unwrap();
        assert_eq!(
            renderer.stats().target_generations,
            second_stats.target_generations + 1
        );
        assert!(renderer.render(0, 0, &scene).unwrap().is_none());
    }

    #[test]
    #[ignore = "requires a graphics adapter; run explicitly for viewport qualification"]
    fn viewport_renders_grid_and_colored_selection_guides() {
        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        let scene = ViewportScene {
            default_sky: false,
            environment: engine_world::SceneEnvironment::default(),
            camera_position: [0.0; 3],
            view_projection: identity_matrix(),
            meshes: Vec::new(),
            lights: Vec::new(),
            guides: vec![ViewportGuide {
                key: 42,
                vertices: vec![[-0.8, 0.0, 0.2], [0.8, 0.0, 0.2]],
                color: [0.1, 0.8, 1.0, 1.0],
            }],
            grid_vertices: vec![[-0.8, 0.5, 0.2], [0.8, 0.5, 0.2]],
            clear_color: [0.0, 0.0, 0.0, 1.0],
        };
        let frame = renderer.render(64, 64, &scene).unwrap().unwrap();
        let grid_region = &frame.rgba8[..24 * 64 * 4];
        assert!(
            grid_region
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[0] > 0)
        );
        assert!(
            frame
                .rgba8
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| { pixel[2] > 100 && pixel[1] > pixel[0].saturating_mul(2) })
        );
    }

    #[test]
    fn frustum_keeps_intersecting_bounds_and_rejects_outside_bounds() {
        use glam::{Mat4, Vec3};
        let mesh = selected_cube(Mat4::IDENTITY);
        let bounds = GeometryBounds::new(&mesh.geometry.vertices);
        assert!(bounds.in_view(Mat4::from_translation(Vec3::new(1.4, 0., 0.4))));
        assert!(bounds.in_view(Mat4::from_scale_rotation_translation(
            Vec3::new(-3., 1., 1.),
            glam::Quat::from_rotation_z(0.4),
            Vec3::new(2., 0., 0.4),
        )));
        assert!(!bounds.in_view(Mat4::from_translation(Vec3::new(1.6, 0., 0.4))));
        assert!(!bounds.in_view(Mat4::from_translation(Vec3::new(0., 0., -0.6))));
        assert!(!bounds.in_view(Mat4::from_translation(Vec3::new(0., 0., 1.6))));
    }

    #[test]
    #[ignore = "requires a physical or software graphics adapter"]
    fn large_scene_reuses_geometry_and_draws_only_visible_instances() {
        use glam::{Mat4, Vec3};
        let mut cache = ViewportGeometryCache::default();
        let primitive = engine_world::Primitive::Cube { size: 0.6 };
        let (mesh_key, geometry) = cache.primitive(&primitive).unwrap();
        cache.finish_frame();
        assert!(std::sync::Arc::ptr_eq(
            &geometry,
            &cache.primitive(&primitive).unwrap().1,
        ));
        let mut visible = selected_cube(Mat4::from_translation(Vec3::new(0., 0., 0.5)));
        visible.selected = false;
        visible.textures.cast_shadows = false;
        visible.geometry = geometry;
        visible.mesh_key = mesh_key;
        let mut scene = ViewportScene {
            default_sky: false,
            environment: engine_world::SceneEnvironment::default(),
            camera_position: [0.; 3],
            view_projection: identity_matrix(),
            meshes: vec![visible.clone()],
            lights: Vec::new(),
            guides: Vec::new(),
            grid_vertices: Vec::new(),
            clear_color: [0., 0., 0., 1.],
        };
        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        let reference = renderer.render(64, 64, &scene).unwrap().unwrap();
        let uploads = renderer.stats().mesh_uploads;
        for key in 100..10_100 {
            scene.meshes.push(ViewportMesh {
                instance_key: key,
                model: Mat4::from_translation(Vec3::new(4., 0., 0.5)).to_cols_array(),
                ..visible.clone()
            });
        }
        let frame = renderer.render(64, 64, &scene).unwrap().unwrap();
        assert_eq!(frame.rgba8, reference.rgba8);
        assert_eq!(renderer.stats().mesh_uploads, uploads);
        assert_eq!(renderer.instances.len(), 2);
        assert_eq!(renderer.shadow_stats().caster_draws, 0);
    }

    fn selected_cube(model: glam::Mat4) -> ViewportMesh {
        let primitive = engine_world::Primitive::Cube { size: 1.0 }.mesh().unwrap();
        ViewportMesh {
            reflection: 0.0,
            double_sided: false,
            textures: engine_world::SurfaceTextures::default(),
            instance_key: 10,
            mesh_key: 20,
            geometry: crate::ViewportGeometry::new(
                primitive
                    .positions
                    .iter()
                    .zip(&primitive.normals)
                    .map(|(position, normal)| ViewportVertex {
                        uv: [0.0; 2],
                        position: *position,
                        normal: *normal,
                    })
                    .collect(),
                primitive.indices,
            ),
            model: model.to_cols_array(),
            color: [0.2, 0.35, 0.65, 1.0],
            selected: true,
            highlight: None,
        }
    }

    #[test]
    #[ignore = "requires a physical or software graphics adapter"]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "projected fixture samples lie inside the 256-pixel render target"
    )]
    fn environment_sun_shades_cube_faces_consistently_when_orbiting() {
        use glam::{Mat4, Vec3};
        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        let root = std::env::temp_dir().join(format!("rustic-lighting-hdr-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        image::codecs::hdr::HdrEncoder::new(std::fs::File::create(root.join("sky.hdr")).unwrap())
            .encode(&[image::Rgb([4.0, 0.2, 0.1]); 8], 4, 2)
            .unwrap();
        renderer.set_environment_root(&root);
        let mut mesh = selected_cube(Mat4::IDENTITY);
        mesh.color = [1.0; 4];
        for eye in [Vec3::new(3.0, 2.0, 3.0), Vec3::new(-3.0, 2.0, -3.0)] {
            let view = glam::camera::rh::view::look_at_mat4(eye, Vec3::ZERO, Vec3::Y);
            let projection = glam::camera::rh::proj::directx::perspective(
                55.0_f32.to_radians(),
                1.0,
                0.05,
                10_000.0,
            );
            let view_projection = projection * view;
            for environment in [
                engine_world::SceneEnvironment {
                    enabled: true,
                    sun_intensity: 8.0,
                    sun_color: [1.0; 3],
                    sun_direction: eye.to_array(),
                    ..Default::default()
                },
                engine_world::SceneEnvironment {
                    enabled: true,
                    sky_image: "sky.hdr".into(),
                    rotation_degrees: 180.0,
                    exposure: 1.5,
                    ambient_color: [0.214, 0.477, 0.85],
                    ambient_intensity: 5.0,
                    sun_color: [1.0, 0.7, 0.0],
                    sun_intensity: 10.0,
                    sun_direction: [0.3, 0.8, 0.4],
                    haze_density: 0.098,
                    haze_start: 100.0,
                    ..Default::default()
                },
            ] {
                let scene = ViewportScene {
                    default_sky: false,
                    environment,
                    camera_position: eye.to_array(),
                    view_projection: view_projection.to_cols_array(),
                    meshes: vec![mesh.clone()],
                    lights: Vec::new(),
                    guides: Vec::new(),
                    grid_vertices: Vec::new(),
                    clear_color: [0.0, 0.0, 0.0, 1.0],
                };
                let frame = renderer.render(256, 256, &scene).unwrap().unwrap();
                for axis in 0..3 {
                    let normal = Vec3::AXES[axis] * eye[axis].signum();
                    let mut face_value: Option<u8> = None;
                    for u in [-0.2, 0.0, 0.2] {
                        for v in [-0.2, 0.0, 0.2] {
                            let position = normal * 0.5
                                + Vec3::AXES[(axis + 1) % 3] * u
                                + Vec3::AXES[(axis + 2) % 3] * v;
                            let clip = view_projection * position.extend(1.0);
                            let ndc = clip.truncate() / clip.w;
                            let x = ((ndc.x * 0.5 + 0.5) * 256.0) as usize;
                            let y = ((0.5 - ndc.y * 0.5) * 256.0) as usize;
                            let pixel = frame.rgba8[(y * 256 + x) * 4];
                            assert!(pixel < 250, "sun-lit cube face clipped at {position}");
                            if let Some(value) = face_value {
                                assert!(
                                    pixel.abs_diff(value) <= 1,
                                    "flat face has a dark patch at {position}: {pixel} vs {value}"
                                );
                            }
                            face_value = Some(pixel);
                        }
                    }
                }
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "requires a graphics adapter; run explicitly for viewport qualification"]
    fn authored_highlight_renders_independent_fill_and_outline() {
        use glam::{Mat4, Vec3};

        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        let mut mesh = selected_cube(Mat4::IDENTITY);
        mesh.selected = false;
        let eye = Vec3::new(0.0, 0.0, -5.0);
        let view = glam::camera::rh::view::look_at_mat4(eye, Vec3::ZERO, Vec3::Y);
        let projection = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
        let mut scene = ViewportScene {
            default_sky: false,
            environment: engine_world::SceneEnvironment::default(),
            camera_position: eye.to_array(),
            view_projection: (projection * view).to_cols_array(),
            meshes: vec![mesh],
            lights: Vec::new(),
            guides: Vec::new(),
            grid_vertices: Vec::new(),
            clear_color: [0.0, 0.0, 0.0, 1.0],
        };
        let baseline = renderer.render(128, 128, &scene).unwrap().unwrap();
        let mut highlight = engine_world::Highlight {
            fill_color: [0.0, 1.0, 0.0],
            fill_transparency: 0.0,
            outline_color: [1.0, 0.0, 1.0],
            outline_thickness: 6.0,
            ..Default::default()
        };
        scene.meshes[0].highlight = Some(highlight);
        let highlighted = renderer.render(128, 128, &scene).unwrap().unwrap();
        let has_outline = |rgba: &[u8]| {
            rgba.as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[0] >= 250 && pixel[1] == 0 && pixel[2] >= 250)
        };
        let center = (64 * 128 + 64) * 4;
        assert!(highlighted.rgba8[center + 1] >= 250);
        assert!(has_outline(&highlighted.rgba8));
        let mut disabled = highlight;
        disabled.fill_transparency = 1.0;
        disabled.outline_enabled = false;
        scene.meshes[0].highlight = Some(disabled);
        let hidden = renderer.render(128, 128, &scene).unwrap().unwrap();
        assert_eq!(baseline.rgba8, hidden.rgba8);

        let mut cover = scene.meshes[0].clone();
        cover.instance_key += 1;
        cover.highlight = None;
        cover.model = Mat4::from_scale_rotation_translation(
            Vec3::new(0.4, 1.0, 0.2),
            glam::Quat::IDENTITY,
            Vec3::new(0.4, 0.0, -0.75),
        )
        .to_cols_array();
        scene.meshes.push(cover.clone());
        scene.meshes[0].highlight = None;
        let partially_occluded = renderer.render(128, 128, &scene).unwrap().unwrap();
        scene.meshes[0].highlight = Some(highlight);
        let partial_highlight = renderer.render(128, 128, &scene).unwrap().unwrap();
        let covered_edge = (64 * 128 + 50) * 4;
        assert_ne!(
            &highlighted.rgba8[covered_edge..covered_edge + 4],
            &partially_occluded.rgba8[covered_edge..covered_edge + 4]
        );
        assert_eq!(
            &partial_highlight.rgba8[covered_edge..covered_edge + 4],
            &partially_occluded.rgba8[covered_edge..covered_edge + 4]
        );
        assert!(partial_highlight.rgba8[center + 1] >= 250);

        cover.model = Mat4::from_scale_rotation_translation(
            Vec3::splat(2.0),
            glam::Quat::IDENTITY,
            Vec3::new(0.0, 0.0, -2.0),
        )
        .to_cols_array();
        scene.meshes[1] = cover;
        scene.meshes[0].highlight = None;
        let occluded = renderer.render(128, 128, &scene).unwrap().unwrap();

        scene.meshes[0].highlight = Some(highlight);
        let depth_tested = renderer.render(128, 128, &scene).unwrap().unwrap();
        assert_eq!(occluded.rgba8, depth_tested.rgba8);

        highlight.always_on_top = true;
        scene.meshes[0].highlight = Some(highlight);
        let overlay = renderer.render(128, 128, &scene).unwrap().unwrap();
        assert!(overlay.rgba8[center + 1] >= 250);
        assert!(has_outline(&overlay.rgba8));

        highlight.outline_enabled = false;
        highlight.fill_transparency = 0.5;
        scene.meshes[0].highlight = Some(highlight);
        let fill_only = renderer.render(128, 128, &scene).unwrap().unwrap();
        let blended = occluded.rgba8[center + 1].midpoint(overlay.rgba8[center + 1]);
        assert!(fill_only.rgba8[center + 1].abs_diff(blended) <= 1);
        assert!(!has_outline(&fill_only.rgba8));
    }

    #[test]
    fn selection_outline_stays_bounded_near_camera_aligned_axes() {
        // Sweep through the axis-aligned views that used to divide by a nearly
        // zero projected radius. Include rotation and nonuniform object scale.
        for model in [
            glam::Mat4::IDENTITY,
            glam::Mat4::from_rotation_y(0.4)
                * glam::Mat4::from_scale(glam::Vec3::new(0.35, 0.5, 1.25)),
        ] {
            let mesh = selected_cube(model);
            for axis in [glam::Vec3::X, glam::Vec3::Y, glam::Vec3::Z] {
                let tangent = if axis == glam::Vec3::Y {
                    glam::Vec3::X
                } else {
                    glam::Vec3::Y
                };
                for offset in [-0.1, -0.01, -0.001, -0.0001, 0.0, 0.0001, 0.001, 0.01, 0.1] {
                    let eye = (axis + tangent * offset).normalize() * 3.0;
                    let view = glam::camera::rh::view::look_at_mat4(eye, glam::Vec3::ZERO, tangent);
                    let projection = glam::camera::rh::proj::directx::perspective(
                        60.0_f32.to_radians(),
                        1.0,
                        0.1,
                        100.0,
                    );
                    let outline = glam::Mat4::from_cols_array(&selection_outline_model(
                        &mesh,
                        (projection * view).to_cols_array(),
                        256,
                        256,
                    ));
                    assert!(outline.is_finite());
                    for column in 0..3 {
                        let ratio = outline.col(column).length() / model.col(column).length();
                        assert!(
                            (1.0..1.25).contains(&ratio),
                            "outline inflated by {ratio} at {eye}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "requires a graphics adapter; run explicitly for viewport qualification"]
    fn selection_outline_remains_a_border_when_orbiting_through_aligned_views() {
        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        let mesh = selected_cube(glam::Mat4::IDENTITY);
        for axis in [glam::Vec3::X, glam::Vec3::Y, glam::Vec3::Z] {
            let tangent = if axis == glam::Vec3::Y {
                glam::Vec3::X
            } else {
                glam::Vec3::Y
            };
            for offset in [-0.01, -0.001, 0.0, 0.001, 0.01] {
                let eye = (axis + tangent * offset).normalize() * 3.0;
                let view = glam::camera::rh::view::look_at_mat4(eye, glam::Vec3::ZERO, tangent);
                let projection = glam::camera::rh::proj::directx::perspective(
                    60.0_f32.to_radians(),
                    1.0,
                    0.1,
                    100.0,
                );
                let scene = ViewportScene {
                    default_sky: false,
                    environment: engine_world::SceneEnvironment::default(),
                    camera_position: [0.0; 3],
                    view_projection: (projection * view).to_cols_array(),
                    meshes: vec![mesh.clone()],
                    lights: Vec::new(),
                    guides: Vec::new(),
                    grid_vertices: Vec::new(),
                    clear_color: [0.0, 0.0, 0.0, 1.0],
                };
                let frame = renderer.render(256, 256, &scene).unwrap().unwrap();
                let mut orange_pixels = 0;
                for (index, pixel) in frame.rgba8.as_chunks::<4>().0.iter().enumerate() {
                    if pixel[0] > 64 && pixel[0] > pixel[1] && pixel[1] > pixel[2] {
                        orange_pixels += 1;
                        let x = index % 256;
                        let y = index / 256;
                        assert!(
                            (75..181).contains(&x) && (75..181).contains(&y),
                            "outline escaped cube border at ({x}, {y}) for camera {eye}"
                        );
                    }
                }
                assert!(orange_pixels > 0, "missing outline for camera {eye}");
                assert!(
                    orange_pixels < 2000,
                    "outline covered {orange_pixels} pixels for camera {eye}"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires a graphics adapter; run explicitly for viewport qualification"]
    fn selection_outline_preserves_concave_mesh_surfaces() {
        let primitive = engine_world::Primitive::Torus {
            major_radius: 0.7,
            minor_radius: 0.25,
            segments: 32,
            sides: 16,
        }
        .mesh()
        .unwrap();
        let mut mesh = selected_cube(glam::Mat4::IDENTITY);
        mesh.geometry = ViewportGeometry::new(
            primitive
                .positions
                .iter()
                .zip(&primitive.normals)
                .map(|(position, normal)| ViewportVertex {
                    uv: [0.0; 2],
                    position: *position,
                    normal: *normal,
                })
                .collect(),
            primitive.indices,
        );
        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        for eye in [
            glam::Vec3::new(0.0, 3.0, 0.1),
            glam::Vec3::new(0.0, 1.5, 3.0),
            glam::Vec3::new(2.0, 0.2, 3.0),
        ] {
            let view = glam::camera::rh::view::look_at_mat4(eye, glam::Vec3::ZERO, glam::Vec3::Y);
            let projection = glam::camera::rh::proj::directx::perspective(
                60.0_f32.to_radians(),
                1.0,
                0.1,
                100.0,
            );
            let mut scene = ViewportScene {
                default_sky: false,
                environment: engine_world::SceneEnvironment {
                    enabled: true,
                    sky_color: [0.; 3],
                    ambient_color: [1.; 3],
                    ambient_intensity: 1.,
                    sun_intensity: 0.,
                    haze_density: 0.,
                    ..engine_world::SceneEnvironment::default()
                },
                camera_position: eye.to_array(),
                view_projection: (projection * view).to_cols_array(),
                meshes: vec![mesh.clone()],
                lights: Vec::new(),
                guides: Vec::new(),
                grid_vertices: Vec::new(),
                clear_color: [0.0, 0.0, 0.0, 1.0],
            };
            scene.meshes[0].selected = false;
            let baseline = renderer.render(256, 256, &scene).unwrap().unwrap();
            scene.meshes[0].selected = true;
            let selected = renderer.render(256, 256, &scene).unwrap().unwrap();
            let pixel = |frame: &RenderedFrame, x: usize, y: usize| -> [u8; 4] {
                frame.rgba8[(y * 256 + x) * 4..(y * 256 + x + 1) * 4]
                    .try_into()
                    .unwrap()
            };
            let fully_covered_blue = baseline
                .rgba8
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| p[2])
                .max()
                .unwrap();
            let mut surface_pixels = 0;
            for y in 1..255 {
                for x in 1..255 {
                    // Exclude the antialiased silhouette, where orange may
                    // legitimately share a pixel with the original surface. Flat
                    // ambient lighting gives an exact full-coverage reference;
                    // HDR tone mapping makes partially covered edges nonlinear.
                    if (y - 1..=y + 1).all(|ny| {
                        (x - 1..=x + 1).all(|nx| pixel(&baseline, nx, ny)[2] == fully_covered_blue)
                    }) {
                        surface_pixels += 1;
                        assert_eq!(
                            pixel(&selected, x, y),
                            pixel(&baseline, x, y),
                            "selection painted a mesh surface at ({x}, {y}) for camera {eye}"
                        );
                    }
                }
            }
            assert!(
                surface_pixels > 500,
                "fixture must contain visible surfaces"
            );
            assert!(
                selected
                    .rgba8
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|p| { p[0] > 64 && p[0] > p[1] && p[1] > p[2] }),
                "selection must still have an orange border"
            );
        }
    }

    #[test]
    #[ignore = "requires a graphics adapter; run explicitly for viewport qualification"]
    fn selection_outline_respects_unselected_occluders_and_backgrounds() {
        let view = glam::camera::rh::view::look_at_mat4(
            glam::Vec3::new(0.0, 0.0, 3.0),
            glam::Vec3::ZERO,
            glam::Vec3::Y,
        );
        let projection =
            glam::camera::rh::proj::directx::perspective(60.0_f32.to_radians(), 1.0, 0.1, 100.0);
        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        for z in [-1.0, 1.0] {
            let mut other = selected_cube(
                glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.0, z))
                    * glam::Mat4::from_scale(glam::Vec3::new(4.0, 4.0, 0.1)),
            );
            other.instance_key = 11;
            other.selected = false;
            for other_first in [false, true] {
                let mut meshes = vec![selected_cube(glam::Mat4::IDENTITY), other.clone()];
                if other_first {
                    meshes.reverse();
                }
                let scene = ViewportScene {
                    default_sky: false,
                    environment: engine_world::SceneEnvironment::default(),
                    camera_position: [0.0, 0.0, 3.0],
                    view_projection: (projection * view).to_cols_array(),
                    meshes,
                    lights: Vec::new(),
                    guides: Vec::new(),
                    grid_vertices: Vec::new(),
                    clear_color: [0.0, 0.0, 0.0, 1.0],
                };
                let frame = renderer.render(256, 256, &scene).unwrap().unwrap();
                let orange_pixels = frame
                    .rgba8
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|p| p[0] > 64 && p[0] > p[1] && p[1] > p[2])
                    .count();
                if z < 0.0 {
                    assert!(orange_pixels > 0, "background must not mask the outline");
                } else {
                    assert_eq!(orange_pixels, 0, "foreground must hide the outline");
                }
            }
        }
    }

    #[test]
    #[ignore = "requires a graphics adapter; run explicitly for viewport qualification"]
    fn selection_outline_width_is_constant_across_object_scales() {
        let primitive = engine_world::Primitive::Cube { size: 1.0 }
            .mesh()
            .expect("cube mesh");
        let vertices = primitive
            .positions
            .iter()
            .zip(&primitive.normals)
            .map(|(position, normal)| ViewportVertex {
                uv: [0.0; 2],
                position: *position,
                normal: *normal,
            })
            .collect::<Vec<_>>();
        let mesh = |scale: f32| ViewportMesh {
            reflection: 0.0,
            double_sided: false,
            textures: engine_world::SurfaceTextures::default(),
            instance_key: 10,
            mesh_key: 20,
            geometry: crate::ViewportGeometry::new(vertices.clone(), primitive.indices.clone()),
            model: glam::Mat4::from_scale(glam::Vec3::new(scale, 0.5, 0.5)).to_cols_array(),
            color: [0.2, 0.35, 0.65, 1.0],
            selected: true,
            highlight: None,
        };
        let view = glam::camera::rh::view::look_at_mat4(
            glam::Vec3::new(0.0, 0.0, -3.0),
            glam::Vec3::ZERO,
            glam::Vec3::Y,
        );
        let projection =
            glam::camera::rh::proj::directx::perspective(60.0_f32.to_radians(), 1.0, 0.1, 100.0);
        let scene = |scale| ViewportScene {
            default_sky: false,
            environment: engine_world::SceneEnvironment::default(),
            camera_position: [0.0; 3],
            view_projection: (projection * view).to_cols_array(),
            meshes: vec![mesh(scale)],
            lights: Vec::new(),
            guides: Vec::new(),
            grid_vertices: Vec::new(),
            clear_color: [0.0, 0.0, 0.0, 1.0],
        };
        let outline_run = |frame: &RenderedFrame| {
            let row = frame.height as usize / 2;
            let pixels =
                &frame.rgba8[row * frame.width as usize * 4..(row + 1) * frame.width as usize * 4];
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .skip_while(|pixel| pixel[0] < 64)
                .take_while(|pixel| pixel[0] > pixel[1] && pixel[1] > pixel[2])
                .count()
        };

        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        let small = renderer.render(256, 256, &scene(0.35)).unwrap().unwrap();
        let large = renderer.render(256, 256, &scene(1.25)).unwrap().unwrap();
        let small_width = outline_run(&small);
        let large_width = outline_run(&large);
        assert!(small_width > 0, "small object must have a visible outline");
        assert!(large_width > 0, "large object must have a visible outline");
        assert!(
            small_width.abs_diff(large_width) <= 1,
            "outline changed from {small_width}px to {large_width}px"
        );
    }
}

fn effect_geometry_key(entity: engine_world::EntityId, index: usize) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (entity, index, "effect-geometry").hash(&mut hasher);
    hasher.finish()
}
fn resolve_effect_textures(
    scene: &mut ViewportScene,
    frame: &engine_world::effects::EffectFrame,
    paths: &HashMap<engine_world::AssetId, String>,
) {
    use engine_world::TextureMap;
    for (index, geometry) in frame.geometry.iter().enumerate() {
        if let Some(mesh) = scene
            .meshes
            .iter_mut()
            .find(|m| m.instance_key == effect_geometry_key(geometry.entity, index))
            && let Some(path) = geometry.texture.and_then(|id| paths.get(&id))
        {
            mesh.textures
                .maps
                .insert(TextureMap::BaseColor, path.clone());
        }
    }
    for decal in &frame.decals {
        if let Some(mesh) = scene
            .meshes
            .iter_mut()
            .find(|m| m.instance_key == decals::key(decal.entity))
        {
            if let Some(path) = decal.appearance.texture.and_then(|id| paths.get(&id)) {
                mesh.textures
                    .maps
                    .insert(TextureMap::BaseColor, path.clone());
            }
            if let Some(path) = decal.normal_map.and_then(|id| paths.get(&id)) {
                mesh.textures.maps.insert(TextureMap::Normal, path.clone());
            }
            mesh.textures.emissive_strength = decal.appearance.emission;
        }
    }
}

/// Applies extraction-time camera, lighting, surface and PBR geometry modifiers.
/// Call this once for custom editor viewports, then pass the same frame to
/// `SceneViewportRenderer::set_effect_frame` for transparent geometry and camera passes.
#[allow(
    clippy::too_many_lines,
    reason = "frame modifiers are applied together before immutable rendering"
)]
pub fn append_effect_frame(scene: &mut ViewportScene, frame: &engine_world::effects::EffectFrame) {
    use glam::{Mat4, Quat, Vec3};
    let pivot = Vec3::from_array(scene.camera_position);
    let offset = Mat4::from_translation(pivot + frame.camera_offset)
        * Mat4::from_quat(Quat::from_euler(
            glam::EulerRot::XYZ,
            frame.camera_rotation.x,
            frame.camera_rotation.y,
            frame.camera_rotation.z,
        ))
        * Mat4::from_translation(-pivot);
    scene.view_projection =
        (Mat4::from_cols_array(&scene.view_projection) * offset.inverse()).to_cols_array();
    scene.camera_position =
        (Vec3::from_array(scene.camera_position) + frame.camera_offset).to_array();
    for modifier in &frame.lights {
        if let Some(light) = scene
            .lights
            .iter_mut()
            .find(|light| light.entity == modifier.target)
        {
            light.color = modifier.color;
            light.intensity = modifier.intensity;
        }
    }
    for modifier in &frame.surfaces {
        for mesh in &mut scene.meshes {
            if !material::surface_matches(modifier, mesh) {
                continue;
            }
            let _ = modifier; // Per-pixel masked tint is applied by the surface shader.
        }
    }
    for outline in &frame.outlines {
        for mesh in &mut scene.meshes {
            if outline
                .targets
                .iter()
                .any(|id| effect_entity_matches(*id, mesh.instance_key))
            {
                mesh.selected = true;
            }
        }
    }
    for water in &frame.water {
        for mesh in &mut scene.meshes {
            if !effect_entity_matches(water.target, mesh.instance_key) {
                continue;
            }
            let model = Mat4::from_cols_array(&mesh.model);
            let inverse = model.inverse();
            mesh.mesh_key = geometry_key(&("water-mesh", mesh.instance_key));
            for vertex in &mut std::sync::Arc::make_mut(&mut mesh.geometry).vertices {
                let world = model.transform_point3(Vec3::from_array(vertex.position));
                let sample = water.disturbance.sample(world);
                vertex.position = inverse
                    .transform_point3(world + Vec3::Y * sample.displacement)
                    .to_array();
                vertex.normal = model
                    .transpose()
                    .transform_vector3(sample.normal)
                    .normalize_or_zero()
                    .to_array();
            }
        }
    }
    let projected: Vec<_> = frame
        .decals
        .iter()
        .filter_map(|decal| decals::project(scene, decal))
        .collect();
    scene.meshes.extend(projected);
    for (index, geometry) in frame
        .geometry
        .iter()
        .enumerate()
        .filter(|(_, g)| g.pbr || g.material.is_some())
    {
        let key = effect_geometry_key(geometry.entity, index);
        scene.meshes.push(ViewportMesh {
            reflection: 0.0,
            double_sided: false,
            textures: engine_world::SurfaceTextures {
                effect_source: Some(geometry.entity),
                material: geometry.material,
                cast_shadows: geometry.cast_shadows,
                receive_shadows: geometry.receive_shadows,
                visibility_layers: frame
                    .effect_layers
                    .get(&geometry.entity)
                    .copied()
                    .unwrap_or(u32::MAX),
                pbr: geometry.pbr,
                emissive_strength: (geometry.emission - 1.).max(0.),
                emissive_color: [geometry.color[0], geometry.color[1], geometry.color[2]],
                ..Default::default()
            },
            instance_key: key,
            mesh_key: key,
            geometry: crate::ViewportGeometry::new(
                geometry
                    .mesh
                    .positions
                    .iter()
                    .enumerate()
                    .map(|(i, p)| ViewportVertex {
                        position: *p,
                        normal: geometry
                            .mesh
                            .normals
                            .get(i)
                            .copied()
                            .unwrap_or([0., 1., 0.]),
                        uv: geometry.mesh.tex_coords.get(i).copied().unwrap_or([0., 0.]),
                    })
                    .collect(),
                geometry.mesh.indices.clone(),
            ),
            model: Mat4::IDENTITY.to_cols_array(),
            color: geometry.color,
            selected: false,
            highlight: None,
        });
    }
}
fn effect_in_view(
    frame: &engine_world::effects::EffectFrame,
    entity: engine_world::EntityId,
    camera: glam::Vec3,
) -> bool {
    frame
        .effect_render_distances
        .get(&entity)
        .is_none_or(|(center, radius, distance)| center.distance(camera) - radius <= *distance)
}
fn effect_entity_matches(entity: engine_world::EntityId, key: u64) -> bool {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    entity.hash(&mut h);
    if h.finish() == key {
        return true;
    }
    // Imported models use a stable (owner, source mesh index) key.
    (0..256usize).any(|index| {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (entity, index).hash(&mut h);
        h.finish() == key
    })
}

fn render_surface(
    world: &engine_world::SceneWorld,
    entity: engine_world::EntityId,
) -> engine_world::SurfaceTextures {
    let mut textures = world.resolved_textures(entity);
    textures.material = world
        .material(entity)
        .ok()
        .flatten()
        .map(|m| m.asset)
        .or(textures.material);
    textures.visibility_layers = world
        .part_attributes(entity)
        .unwrap_or_default()
        .visibility_layers;
    textures
}
/// Frame-to-frame cache for reusable primitive and imported geometry.
#[derive(Default)]
pub struct ViewportGeometryCache {
    meshes: HashMap<u64, (std::sync::Arc<ViewportGeometry>, u64)>,
    frame: u64,
}

impl ViewportGeometryCache {
    pub fn primitive(
        &mut self,
        primitive: &engine_world::Primitive,
    ) -> Option<(u64, std::sync::Arc<ViewportGeometry>)> {
        use engine_world::Primitive;
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        "primitive".hash(&mut hash);
        std::mem::discriminant(primitive).hash(&mut hash);
        match primitive {
            Primitive::Cube { size } => size.to_bits().hash(&mut hash),
            Primitive::RectangularPrism { size } => size.map(f32::to_bits).hash(&mut hash),
            Primitive::Plane { size } | Primitive::Rectangle2d { size } => {
                size.map(f32::to_bits).hash(&mut hash);
            }
            Primitive::Sphere {
                radius,
                segments,
                rings,
            } => (radius.to_bits(), segments, rings).hash(&mut hash),
            Primitive::Cylinder {
                radius,
                height,
                segments,
            }
            | Primitive::Cone {
                radius,
                height,
                segments,
            } => {
                (radius.to_bits(), height.to_bits(), segments).hash(&mut hash);
            }
            Primitive::Capsule {
                radius,
                height,
                segments,
                rings,
            } => {
                (radius.to_bits(), height.to_bits(), segments, rings).hash(&mut hash);
            }
            Primitive::Torus {
                major_radius,
                minor_radius,
                segments,
                sides,
            } => {
                (
                    major_radius.to_bits(),
                    minor_radius.to_bits(),
                    segments,
                    sides,
                )
                    .hash(&mut hash);
            }
            Primitive::Circle2d { radius, segments } => {
                (radius.to_bits(), segments).hash(&mut hash);
            }
            Primitive::Editable { mesh } => {
                for data in [&mesh.positions, &mesh.normals] {
                    data.len().hash(&mut hash);
                    for v in data {
                        v.map(f32::to_bits).hash(&mut hash);
                    }
                }
                for uv in &mesh.tex_coords {
                    uv.map(f32::to_bits).hash(&mut hash);
                }
                mesh.indices.hash(&mut hash);
            }
            Primitive::Polygon2d { points } => {
                for point in points {
                    point.map(f32::to_bits).hash(&mut hash);
                }
            }
        }
        let key = hash.finish();
        if let Some((geometry, frame)) = self.meshes.get_mut(&key) {
            *frame = self.frame;
            return Some((key, geometry.clone()));
        }
        let mesh = primitive.mesh().ok()?;
        let geometry = self.mesh(key, || {
            ViewportGeometry::new(
                mesh.positions
                    .into_iter()
                    .zip(mesh.normals)
                    .zip(mesh.tex_coords)
                    .map(|((position, normal), uv)| ViewportVertex {
                        uv,
                        position,
                        normal,
                    })
                    .collect(),
                mesh.indices,
            )
        });
        Some((key, geometry))
    }

    pub fn mesh(
        &mut self,
        key: u64,
        build: impl FnOnce() -> std::sync::Arc<ViewportGeometry>,
    ) -> std::sync::Arc<ViewportGeometry> {
        let (geometry, frame) = self
            .meshes
            .entry(key)
            .or_insert_with(|| (build(), self.frame));
        *frame = self.frame;
        geometry.clone()
    }

    pub fn finish_frame(&mut self) {
        self.meshes.retain(|_, (_, frame)| *frame == self.frame);
        self.frame = self.frame.wrapping_add(1);
    }

    pub fn clear(&mut self) {
        self.meshes.clear();
    }
}

fn geometry_key(value: &impl Hash) -> u64 {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hash);
    hash.finish()
}

/// Reuses scene extraction and geometry across a game session's frames.
#[derive(Default)]
pub struct GameSceneBuilder {
    world: engine_world::RenderWorldBuffer,
    geometry: ViewportGeometryCache,
}

/// Builds a game frame from the live simulation world. Highest camera order wins.
/// No active camera produces an empty frame instead of a fabricated viewpoint.
pub fn game_scene(world: &engine_world::SceneWorld, aspect: f32) -> ViewportScene {
    GameSceneBuilder::default().build(world, aspect, &std::collections::BTreeMap::new())
}

fn base_game_scene(
    world: &engine_world::SceneWorld,
    aspect: f32,
    extracted: &engine_world::RenderWorld<'_>,
    cache: &mut ViewportGeometryCache,
) -> ViewportScene {
    let mut scene = ViewportScene {
        default_sky: false,
        environment: engine_world::SceneEnvironment::default(),
        camera_position: [0.0; 3],
        view_projection: identity_matrix(),
        meshes: Vec::new(),
        lights: extracted.lights.to_vec(),
        guides: Vec::new(),
        grid_vertices: Vec::new(),
        clear_color: [0.045, 0.06, 0.085, 1.0],
    };
    let Some(camera) = extracted.cameras.last() else {
        return scene;
    };
    // The stock 2D scenes use an orthographic camera and only 2D primitives.
    // An orthographic camera can also render a 3D scene.
    let is_2d = matches!(
        camera.projection,
        engine_world::CameraProjection::Orthographic { .. }
    ) && !extracted.primitives.is_empty()
        && extracted.meshes.is_empty()
        && extracted.primitives.iter().all(|part| {
            matches!(
                part.primitive,
                engine_world::Primitive::Rectangle2d { .. }
                    | engine_world::Primitive::Circle2d { .. }
                    | engine_world::Primitive::Polygon2d { .. }
            )
        });
    scene.default_sky = !is_2d;
    scene.environment = world.environment().clone();
    scene.camera_position = glam::Mat4::from_cols_array(&camera.transform)
        .w_axis
        .truncate()
        .to_array();
    if let Some(t) = &scene.environment.terrain {
        append_terrain_at(t, &mut scene.meshes, Some(scene.camera_position.into()));
    }
    scene.view_projection = camera.view_projection(aspect).to_cols_array();
    for primitive in extracted.primitives {
        let Some((mesh_key, geometry)) = cache.primitive(&primitive.primitive) else {
            continue;
        };
        let key = geometry_key(&primitive.entity);
        scene.meshes.push(ViewportMesh {
            textures: render_surface(world, primitive.entity),
            reflection: world
                .part_attributes(primitive.entity)
                .unwrap_or_default()
                .reflection,
            double_sided: world
                .part_attributes(primitive.entity)
                .unwrap_or_default()
                .double_sided,
            instance_key: key,
            mesh_key,
            geometry,
            model: primitive.transform,
            color: world
                .part_attributes(primitive.entity)
                .unwrap_or_default()
                .color,
            selected: false,
            highlight: world.resolved_highlight(primitive.entity),
        });
    }
    scene
}

/// Batches rigid mesh particles by asset, source mesh and a bounded 16-step color
/// palette, retaining authored geometry and normals in the existing PBR pipeline.
/// Missing model assets produce no substitute geometry.
#[allow(
    clippy::too_many_lines,
    clippy::type_complexity,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "mesh batches use bounded vertex and quantized color budgets"
)]
pub fn append_mesh_particle_models(
    scene: &mut ViewportScene,
    frame: &engine_world::effects::EffectFrame,
    models: &std::collections::BTreeMap<engine_world::AssetId, engine_assets::ModelArtifact>,
) {
    use glam::{Mat4, Quat, Vec3};
    let mut batches: std::collections::BTreeMap<
        (
            engine_world::AssetId,
            Option<engine_world::AssetId>,
            usize,
            [u8; 4],
            engine_world::EntityId,
            u32,
            bool,
            bool,
        ),
        ViewportMesh,
    > = std::collections::BTreeMap::default();
    let mut vertex_budget = 1_000_000usize;
    for particle in &frame.particles {
        let Some(asset) = particle.mesh else {
            continue;
        };
        let Some(model) = models.get(&asset) else {
            continue;
        };
        for (source_index, source) in model.meshes.iter().enumerate() {
            if source.positions.len() > vertex_budget {
                continue;
            }
            vertex_budget -= source.positions.len();
            let source_color = if particle.material.is_some() {
                [1.; 4]
            } else {
                model
                    .materials
                    .get(source.material_index.unwrap_or(0))
                    .map_or([1.; 4], |m| m.base_color)
            };
            let color: [u8; 4] = std::array::from_fn(|i| {
                ((source_color[i] * particle.color[i]).clamp(0., 1.) * 15.).round() as u8
            });
            let batch = batches
                .entry((
                    asset,
                    particle.material,
                    source_index,
                    color,
                    particle.entity,
                    frame
                        .effect_layers
                        .get(&particle.entity)
                        .copied()
                        .unwrap_or(u32::MAX),
                    particle.cast_shadows,
                    particle.receive_shadows,
                ))
                .or_insert_with(|| {
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    (
                        asset,
                        particle.material,
                        source_index,
                        color,
                        particle.entity,
                        frame
                            .effect_layers
                            .get(&particle.entity)
                            .copied()
                            .unwrap_or(u32::MAX),
                        particle.cast_shadows,
                        particle.receive_shadows,
                        "mesh-particles",
                    )
                        .hash(&mut h);
                    let key = h.finish();
                    ViewportMesh {
                        reflection: 0.0,
                        double_sided: false,
                        textures: engine_world::SurfaceTextures {
                            effect_source: Some(particle.entity),
                            material: particle.material,
                            cast_shadows: particle.cast_shadows,
                            receive_shadows: particle.receive_shadows,
                            visibility_layers: frame
                                .effect_layers
                                .get(&particle.entity)
                                .copied()
                                .unwrap_or(u32::MAX),
                            ..engine_world::SurfaceTextures::default()
                        },
                        instance_key: key,
                        mesh_key: key,
                        geometry: crate::ViewportGeometry::new(vec![], vec![]),
                        model: Mat4::IDENTITY.to_cols_array(),
                        color: color.map(|v| f32::from(v) / 15.),
                        selected: false,
                        highlight: None,
                    }
                });
            let mut local = Mat4::IDENTITY;
            let mut node = source.source_node;
            let mut depth = 0;
            while let Some(index) = node {
                if depth >= model.nodes.len() {
                    break;
                }
                let Some(n) = model.nodes.get(index) else {
                    break;
                };
                local = Mat4::from_scale_rotation_translation(
                    glam::DVec3::from_array(n.scale).as_vec3(),
                    glam::DQuat::from_array(n.rotation).as_quat(),
                    glam::DVec3::from_array(n.translation).as_vec3(),
                ) * local;
                node = n.parent;
                depth += 1;
            }
            let transform = Mat4::from_scale_rotation_translation(
                particle.scale * particle.size,
                Quat::from_euler(
                    glam::EulerRot::XYZ,
                    particle.rotation3.x,
                    particle.rotation3.y,
                    particle.rotation3.z,
                ),
                particle.position,
            ) * local;
            let normal_matrix = transform.inverse().transpose();
            let offset = batch.geometry.vertices.len() as u32;
            std::sync::Arc::make_mut(&mut batch.geometry)
                .vertices
                .extend(source.positions.iter().enumerate().map(|(i, p)| {
                    ViewportVertex {
                        position: (transform.transform_point3(Vec3::from_array(*p))
                            + particle.wind * p[1] * p[1])
                            .to_array(),
                        normal: normal_matrix
                            .transform_vector3(Vec3::from_array(
                                source.normals.get(i).copied().unwrap_or([0., 1., 0.]),
                            ))
                            .normalize_or_zero()
                            .to_array(),
                        uv: source.texcoords.get(i).copied().unwrap_or([0.; 2]),
                    }
                }));
            std::sync::Arc::make_mut(&mut batch.geometry)
                .indices
                .extend(source.indices.iter().map(|i| i + offset));
        }
    }
    scene.meshes.extend(batches.into_values());
}

/// Builds one game frame including imported models.
pub fn game_scene_with_models(
    world: &engine_world::SceneWorld,
    aspect: f32,
    models: &std::collections::BTreeMap<engine_world::AssetId, engine_assets::ModelArtifact>,
) -> ViewportScene {
    GameSceneBuilder::default().build(world, aspect, models)
}

impl GameSceneBuilder {
    /// Build a frame from the session's immutable model library.
    pub fn build(
        &mut self,
        world: &engine_world::SceneWorld,
        aspect: f32,
        models: &std::collections::BTreeMap<engine_world::AssetId, engine_assets::ModelArtifact>,
    ) -> ViewportScene {
        let extracted = self.world.extract(world);
        let mut scene = base_game_scene(world, aspect, &extracted, &mut self.geometry);
        append_game_models(
            &mut scene,
            world,
            extracted.meshes,
            models,
            &mut self.geometry,
        );
        self.geometry.finish_frame();
        append_mesh_particle_models(&mut scene, world.effect_frame(), models);
        append_effect_frame(&mut scene, world.effect_frame());
        scene
    }
}

/// Render imported rigid and skinned models using source node poses from the runtime scene.
#[allow(
    clippy::too_many_lines,
    reason = "model geometry and materials use the same extracted pose"
)]
fn append_game_models(
    scene: &mut ViewportScene,
    world: &engine_world::SceneWorld,
    meshes: &[engine_world::RenderMesh],
    models: &std::collections::BTreeMap<engine_world::AssetId, engine_assets::ModelArtifact>,
    cache: &mut ViewportGeometryCache,
) {
    use glam::{Mat4, Vec3};
    for mesh in meshes {
        let entity = mesh.entity;
        let Some(model) = models.get(&mesh.mesh) else {
            continue;
        };
        let mut posed_nodes = HashMap::new();
        if !model.nodes.is_empty() {
            let mut descendants = world.children(entity).unwrap_or_default().to_vec();
            while let Some(id) = descendants.pop() {
                if let Ok(Some(name)) = world.entity_name(id)
                    && let Some(index) = name
                        .strip_prefix("node_")
                        .and_then(|index| index.parse::<usize>().ok())
                    && index < model.nodes.len()
                    && name == format!("node_{index}")
                {
                    posed_nodes
                        .entry(index)
                        .and_modify(|current: &mut engine_world::EntityId| {
                            *current = (*current).min(id);
                        })
                        .or_insert(id);
                }
                descendants.extend_from_slice(world.children(id).unwrap_or_default());
            }
        }
        let owner_inverse =
            (!posed_nodes.is_empty()).then(|| Mat4::from_cols_array(&mesh.transform).inverse());
        let mut matrices = Vec::new();
        for (index, node) in model.nodes.iter().enumerate() {
            if let Some((&id, inverse)) = posed_nodes.get(&index).zip(owner_inverse) {
                matrices.push(
                    world
                        .world_transform(id)
                        .map_or(Mat4::IDENTITY, |t| inverse * t.0),
                );
            } else {
                let local = |node: &engine_assets::ModelNode| {
                    Mat4::from_scale_rotation_translation(
                        glam::DVec3::from_array(node.scale).as_vec3(),
                        glam::DQuat::from_array(node.rotation).as_quat(),
                        glam::DVec3::from_array(node.translation).as_vec3(),
                    )
                };
                let mut matrix = local(node);
                let mut parent = node.parent;
                let mut depth = 0;
                while let Some(index) = parent {
                    if depth >= model.nodes.len() {
                        break;
                    }
                    let Some(node) = model.nodes.get(index) else {
                        break;
                    };
                    matrix = local(node) * matrix;
                    parent = node.parent;
                    depth += 1;
                }
                matrices.push(matrix);
            }
        }
        let textures = render_surface(world, entity);
        let attributes = world.part_attributes(entity).unwrap_or_default();
        for (index, source) in model.meshes.iter().enumerate() {
            let rigid = source
                .source_node
                .and_then(|i| matrices.get(i))
                .map(|&matrix| (matrix, matrix.inverse().transpose()));
            let palette = source.skin.as_ref().map(|skin| {
                skin.joints
                    .iter()
                    .zip(&skin.inverse_bind)
                    .map(|(joint, bind)| {
                        matrices.get(*joint).map(|matrix| {
                            let matrix = *matrix * Mat4::from_cols_array(bind);
                            (matrix, matrix.inverse().transpose())
                        })
                    })
                    .collect::<Vec<_>>()
            });
            let pose_bits = |matrix: Mat4| matrix.to_cols_array().map(f32::to_bits);
            let mut pose = std::collections::hash_map::DefaultHasher::new();
            rigid.map(|(matrix, _)| pose_bits(matrix)).hash(&mut pose);
            if let Some(palette) = &palette {
                for joint in palette {
                    joint.map(|(matrix, _)| pose_bits(matrix)).hash(&mut pose);
                }
            }
            let key = geometry_key(&(entity, index));
            let cache_key = geometry_key(&("game-model", mesh.mesh, index, pose.finish()));
            let geometry = cache.mesh(cache_key, || {
                let vertices = source
                    .positions
                    .iter()
                    .enumerate()
                    .map(|(vertex, p)| {
                        let mut position = Vec3::from_array(*p);
                        let mut normal = Vec3::from_array(
                            source.normals.get(vertex).copied().unwrap_or([0., 1., 0.]),
                        );
                        if let (Some(palette), Some(joints), Some(weights)) = (
                            &palette,
                            source.joints.get(vertex),
                            source.weights.get(vertex),
                        ) {
                            let mut skinned = Vec3::ZERO;
                            let mut n = Vec3::ZERO;
                            let mut total = 0.;
                            for k in 0..4 {
                                if weights[k] <= 0.0 {
                                    continue;
                                }
                                if let Some(Some((matrix, normal_matrix))) =
                                    palette.get(usize::from(joints[k]))
                                {
                                    skinned += matrix.transform_point3(position) * weights[k];
                                    n += normal_matrix.transform_vector3(normal) * weights[k];
                                    total += weights[k];
                                }
                            }
                            if total > 0.0 {
                                position = skinned / total;
                                normal = n.normalize_or_zero();
                            }
                        } else if let Some((matrix, normal_matrix)) = rigid {
                            position = matrix.transform_point3(position);
                            normal = normal_matrix.transform_vector3(normal).normalize_or_zero();
                        }
                        ViewportVertex {
                            uv: source.texcoords.get(vertex).copied().unwrap_or([0.0; 2]),
                            position: position.to_array(),
                            normal: normal.to_array(),
                        }
                    })
                    .collect();
                ViewportGeometry::new(vertices, source.indices.clone())
            });
            let color = attributes.color;
            scene.meshes.push(ViewportMesh {
                reflection: attributes.reflection,
                double_sided: attributes.double_sided,
                textures: textures.clone(),
                instance_key: key,
                mesh_key: if palette.is_some() { key } else { cache_key },
                geometry,
                model: mesh.transform,
                color,
                selected: false,
                highlight: world.resolved_highlight(mesh.entity),
            });
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::float_cmp,
    reason = "tests compare exact deterministic render data"
)]
mod game_view_tests {
    use super::*;
    use engine_world::*;
    use glam::{Quat, Vec3};

    fn fixture() -> (SceneWorld, EntityId, EntityId) {
        let camera = EntitySnapshot {
            camera: Some(Camera::default()),
            local_transform: LocalTransform {
                translation: Vec3::new(0.0, 0.0, -5.0),
                ..LocalTransform::IDENTITY
            },
            ..EntitySnapshot::default()
        };
        let light = EntitySnapshot {
            light: Some(Light::default()),
            ..EntitySnapshot::default()
        };
        let ids = (camera.id, light.id);
        let mut world = SceneWorld::new();
        world
            .apply_commands(&[
                WorldCommand::Spawn(Box::new(camera)),
                WorldCommand::Spawn(Box::new(light)),
                WorldCommand::Spawn(Box::new(EntitySnapshot {
                    primitive: Some(Primitive::Cube { size: 2.0 }),
                    ..EntitySnapshot::default()
                })),
            ])
            .unwrap();
        world.propagate_transforms();
        (world, ids.0, ids.1)
    }

    #[test]
    fn game_view_extracts_double_sided_per_primitive() {
        let (mut world, _, _) = fixture();
        assert!(!game_scene(&world, 1.0).meshes[0].double_sided);
        let id = world
            .entity_ids()
            .find(|id| world.primitive(*id).unwrap().is_some())
            .unwrap();
        let mut attributes = world.part_attributes(id).unwrap();
        attributes.double_sided = true;
        world
            .apply_commands(&[WorldCommand::SetPartAttributes {
                entity: id,
                value: attributes,
            }])
            .unwrap();
        assert!(game_scene(&world, 1.0).meshes[0].double_sided);
    }

    #[test]
    fn game_camera_selection_and_parent_transform() {
        let (mut world, camera, _) = fixture();
        let first = game_scene(&world, 1.0);
        assert_eq!(first.meshes.len(), 1);
        let parent = EntitySnapshot {
            local_transform: LocalTransform {
                translation: Vec3::X,
                ..LocalTransform::IDENTITY
            },
            ..EntitySnapshot::default()
        };
        world
            .apply_commands(&[
                WorldCommand::Spawn(Box::new(parent.clone())),
                WorldCommand::SetParent {
                    child: camera,
                    parent: Some(parent.id),
                },
            ])
            .unwrap();
        world.propagate_transforms();
        assert_ne!(
            first.view_projection,
            game_scene(&world, 1.0).view_projection
        );
        let other = EntitySnapshot {
            camera: Some(Camera {
                order: 10,
                ..Camera::default()
            }),
            ..EntitySnapshot::default()
        };
        world
            .apply_commands(&[WorldCommand::Spawn(Box::new(other.clone()))])
            .unwrap();
        world.propagate_transforms();
        let mut buffer = RenderWorldBuffer::new();
        assert_eq!(
            buffer.extract(&world).cameras.last().unwrap().entity,
            other.id
        );
        world
            .apply_commands(&[
                WorldCommand::SetCamera {
                    entity: camera,
                    value: None,
                },
                WorldCommand::SetCamera {
                    entity: other.id,
                    value: Some(Camera {
                        active: false,
                        ..Camera::default()
                    }),
                },
            ])
            .unwrap();
        assert!(game_scene(&world, 1.0).meshes.is_empty());
    }

    #[test]
    #[ignore = "requires a graphics adapter"]
    #[allow(
        clippy::too_many_lines,
        reason = "keep the complete integration fixture and assertions together"
    )]
    fn game_camera_and_light_attributes_change_rendered_pixels() {
        let (mut world, camera, light) = fixture();
        let mut renderer = SceneViewportRenderer::new(BackendRequest::Auto).unwrap();
        let mut render = |world: &SceneWorld| {
            renderer
                .render(256, 256, &game_scene(world, 1.0))
                .unwrap()
                .unwrap()
        };
        let base = render(&world);
        let center = (128 * 256 + 128) * 4;
        assert!(
            base.rgba8[center] > 100,
            "camera must see the illuminated cube"
        );
        world
            .apply_commands(&[WorldCommand::SetLight {
                entity: light,
                value: Some(Light {
                    intensity: 0.0,
                    ..Light::default()
                }),
            }])
            .unwrap();
        let dark = render(&world);
        assert!(dark.rgba8[center] < base.rgba8[center] / 2);
        world
            .apply_commands(&[WorldCommand::SetLight {
                entity: light,
                value: Some(Light {
                    color: Vec3::X,
                    ..Light::default()
                }),
            }])
            .unwrap();
        let red = render(&world);
        assert!(red.rgba8[center] > red.rgba8[center + 1] * 2);
        world
            .apply_commands(&[
                WorldCommand::SetLocalTransform {
                    entity: light,
                    value: LocalTransform {
                        translation: Vec3::new(0.0, 0.0, -3.0),
                        ..LocalTransform::IDENTITY
                    },
                },
                WorldCommand::SetLight {
                    entity: light,
                    value: Some(Light {
                        kind: LightKind::Point,
                        range: 10.0,
                        ..Light::default()
                    }),
                },
            ])
            .unwrap();
        world.propagate_transforms();
        let point = render(&world);
        world
            .apply_commands(&[WorldCommand::SetLight {
                entity: light,
                value: Some(Light {
                    kind: LightKind::Point,
                    range: 0.5,
                    ..Light::default()
                }),
            }])
            .unwrap();
        assert!(render(&world).rgba8[center] < point.rgba8[center]);
        world
            .apply_commands(&[WorldCommand::SetLight {
                entity: light,
                value: Some(Light {
                    kind: LightKind::Spot,
                    ..Light::default()
                }),
            }])
            .unwrap();
        let spot = render(&world);
        world
            .apply_commands(&[WorldCommand::SetLocalTransform {
                entity: light,
                value: LocalTransform {
                    translation: Vec3::new(0.0, 0.0, -3.0),
                    rotation: Quat::from_rotation_y(std::f32::consts::PI),
                    ..LocalTransform::IDENTITY
                },
            }])
            .unwrap();
        world.propagate_transforms();
        assert!(render(&world).rgba8[center] < spot.rgba8[center]);
        world
            .apply_commands(&[WorldCommand::SetCamera {
                entity: camera,
                value: Some(Camera {
                    projection: CameraProjection::Perspective {
                        vertical_fov_radians: 100.0_f32.to_radians(),
                        near: 0.1,
                        far: 100.0,
                    },
                    ..Camera::default()
                }),
            }])
            .unwrap();
        let wide = render(&world);
        assert_ne!(wide.rgba8, dark.rgba8);
        world
            .apply_commands(&[WorldCommand::SetCamera {
                entity: camera,
                value: Some(Camera {
                    projection: CameraProjection::Orthographic {
                        vertical_size: 6.0,
                        near: 0.1,
                        far: 100.0,
                    },
                    ..Camera::default()
                }),
            }])
            .unwrap();
        let ortho = render(&world);
        assert_ne!(wide.rgba8, ortho.rgba8);
        world
            .apply_commands(&[WorldCommand::SetCamera {
                entity: camera,
                value: Some(Camera {
                    projection: CameraProjection::Orthographic {
                        vertical_size: 6.0,
                        near: 0.1,
                        far: 1.0,
                    },
                    ..Camera::default()
                }),
            }])
            .unwrap();
        assert_ne!(ortho.rgba8, render(&world).rgba8);
        if let Ok(directory) = std::env::var("RUSTIC_RENDER_EVIDENCE") {
            std::fs::create_dir_all(&directory).unwrap();
            for (name, frame) in [
                ("lit", base),
                ("dark", dark),
                ("red", red),
                ("point", point),
                ("spot", spot),
                ("orthographic", ortho),
            ] {
                let mut bytes = format!("P6\n{} {}\n255\n", frame.width, frame.height).into_bytes();
                for pixel in frame.rgba8.as_chunks::<4>().0 {
                    bytes.extend_from_slice(&pixel[..3]);
                }
                std::fs::write(
                    std::path::Path::new(&directory).join(format!("{name}.ppm")),
                    bytes,
                )
                .unwrap();
            }
        }
    }
}
