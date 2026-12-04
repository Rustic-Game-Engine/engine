struct Uniforms {
    inverse_view_projection: mat4x4<f32>,
    first_sky: vec4<f32>,
    next_sky: vec4<f32>,
    options: vec4<f32>,
    haze: vec4<f32>,
    sun: vec4<f32>,
    cloud_layer: vec4<f32>,
    cloud_shape: vec4<f32>,
};
@group(0) @binding(0) var<uniform> uniforms: Uniforms;
@group(0) @binding(1) var panorama: texture_2d<f32>;
@group(0) @binding(2) var cloud_noise: texture_3d<f32>;
@group(0) @binding(3) var cloud_sampler: sampler;
@group(0) @binding(4) var next_panorama: texture_2d<f32>;
struct Output {
    @builtin(position) position: vec4<f32>,
    @location(0) clip: vec2<f32>,
};
@vertex fn vs_main(@builtin(vertex_index) index: u32) -> Output {
    let positions = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    var output: Output;
    output.clip = positions[index];
    output.position = vec4<f32>(output.clip, 1.0, 1.0);
    return output;
}
fn srgb_to_linear(color: vec3<f32>) -> vec3<f32> {
    return select(pow((color + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4)), color / 12.92, color <= vec3<f32>(0.04045));
}
fn display_linear_to_radiance(color: vec3<f32>) -> vec3<f32> {
    // Undo the final pass's Reinhard curve for authored SDR colors.
    return color / (vec3<f32>(1.0) - min(color, vec3<f32>(0.999)));
}
fn texel(panorama_texture: texture_2d<f32>, p: vec2<i32>, size: vec2<i32>, hdr: bool) -> vec3<f32> {
    let color = textureLoad(panorama_texture, vec2<i32>(((p.x % size.x) + size.x) % size.x, clamp(p.y, 0, size.y - 1)), 0).rgb;
    // HDR pixels are linear; ordinary panorama pixels need decoding before filtering.
    if hdr { return color; }
    return srgb_to_linear(color);
}
fn daylight(direction: vec3<f32>) -> vec3<f32> {
    let elevation = max(direction.y, 0.0);
    let horizon = vec3<f32>(0.62, 0.78, 0.91);
    let zenith = vec3<f32>(0.055, 0.23, 0.56);
    let sky = mix(horizon, zenith, pow(elevation, 0.4));
    let ground = mix(horizon, vec3<f32>(0.24, 0.30, 0.38), smoothstep(0.0, 0.55, -direction.y));
    let toward_sun = max(dot(direction, uniforms.sun.xyz), 0.0);
    let glow = 0.4 * pow(toward_sun, 24.0) + 12.0 * smoothstep(0.9995, 0.9998, toward_sun);
    return display_linear_to_radiance(mix(ground, sky, step(0.0, direction.y)))
        + vec3<f32>(1.0, 0.85, 0.63) * glow;
}

// Smooth the interpolation between wrapped 3D noise lattice points.
fn noise_at(point: vec3<f32>) -> f32 {
    let fraction = fract(point);
    let smooth_fraction = fraction * fraction * (vec3<f32>(3.0) - 2.0 * fraction);
    let uvw = (floor(point) + smooth_fraction + vec3<f32>(0.5)) / f32(textureDimensions(cloud_noise).x);
    return textureSampleLevel(cloud_noise, cloud_sampler, uvw, 0.0).r;
}

fn cloud_density(point: vec3<f32>, base: f32, thickness: f32) -> f32 {
    let height = (point.y - base) / thickness;
    let envelope = smoothstep(0.0, 0.22, height) * (1.0 - smoothstep(0.6, 1.0, height));
    let p = point / uniforms.cloud_shape.x;
    let body = noise_at(p + vec3<f32>(9.3, 2.7, 4.5));
    let detail = noise_at(p * 3.0 + vec3<f32>(4.1, 7.9, 3.2));
    let shape = body * 0.8 + detail * 0.2;
    let threshold = mix(0.84, 0.30, uniforms.cloud_layer.x);
    return smoothstep(threshold, threshold + 0.24, shape) * envelope;
}

fn apply_clouds(sky: vec3<f32>, origin: vec3<f32>, direction: vec3<f32>) -> vec3<f32> {
    let max_distance = max(2500.0, 10.0 * max(uniforms.cloud_shape.x, uniforms.cloud_layer.w));
    let base = uniforms.cloud_layer.z;
    let thickness = uniforms.cloud_layer.w;
    let top = base + thickness;
    var entry = 0.0;
    var exit = max_distance;
    if abs(direction.y) > 0.00001 {
        let t0 = (base - origin.y) / direction.y;
        let t1 = (top - origin.y) / direction.y;
        entry = max(entry, min(t0, t1));
        exit = min(exit, max(t0, t1));
    } else if origin.y < base || origin.y > top {
        return sky;
    }
    if exit <= entry { return sky; }

    // Integrate optical depth and single scattering front to back through the layer.
    let stride = (exit - entry) / 24.0;
    let light_direction = uniforms.sun.xyz;
    let light_step = min(thickness * 0.18, uniforms.cloud_shape.x * 0.17);
    var scattered = vec3<f32>(0.0);
    var transmittance = 1.0;
    for (var i = 0u; i < 24u; i++) {
        let distance = entry + (f32(i) + 0.5) * stride;
        let point = origin + distance * direction;
        let density = cloud_density(point, base, thickness);
        if density > 0.001 {
            let shadow = cloud_density(point + light_direction * light_step, base, thickness);
            let illumination = exp(-2.5 * shadow * uniforms.cloud_layer.y);
            let light = mix(vec3<f32>(0.33, 0.45, 0.68), vec3<f32>(5.0, 4.6, 4.0), illumination);
            let fade = 1.0 - smoothstep(max_distance * 0.55, max_distance, distance);
            let opacity = 1.0 - exp(-5.0 * density * fade * uniforms.cloud_layer.y * stride / thickness);
            scattered += transmittance * opacity * light * uniforms.options.w;
            transmittance *= 1.0 - opacity;
            if transmittance < 0.01 { break; }
        }
    }
    return sky * transmittance + scattered;
}

fn sky_radiance(panorama_texture: texture_2d<f32>, source: vec4<f32>, direction: vec3<f32>, uv: vec2<f32>) -> vec3<f32> {
    if source.w > 2.5 { return daylight(direction); }
    if source.w < 0.5 { return display_linear_to_radiance(source.rgb); }
    let hdr = source.w > 1.5;
    let size = vec2<i32>(textureDimensions(panorama_texture));
    let point = uv * vec2<f32>(size) - vec2<f32>(0.5);
    let p = vec2<i32>(floor(point));
    let f = fract(point);
    let top = mix(texel(panorama_texture, p, size, hdr), texel(panorama_texture, p + vec2<i32>(1, 0), size, hdr), f.x);
    let bottom = mix(texel(panorama_texture, p + vec2<i32>(0, 1), size, hdr), texel(panorama_texture, p + vec2<i32>(1, 1), size, hdr), f.x);
    let color = mix(top, bottom, f.y) * exp2(uniforms.options.y);
    if hdr { return color; }
    return display_linear_to_radiance(color);
}
fn radiance_to_display_linear(color: vec3<f32>) -> vec3<f32> {
    return color / (vec3<f32>(1.0) + color);
}
@fragment fn fs_main(input: Output) -> @location(0) vec4<f32> {
    let near = uniforms.inverse_view_projection * vec4<f32>(input.clip, 0.0, 1.0);
    let far = uniforms.inverse_view_projection * vec4<f32>(input.clip, 0.5, 1.0);
    // Difference in homogeneous coordinates avoids subtracting two distant world positions.
    let direction = normalize(far.xyz * near.w - near.xyz * far.w);
    let uv = vec2<f32>(atan2(direction.z, direction.x) / 6.2831853 + 0.5 + uniforms.options.x, acos(clamp(direction.y, -1.0, 1.0)) / 3.1415927);
    var color = sky_radiance(panorama, uniforms.first_sky, direction, uv);
    if uniforms.options.z > 0.0 {
        let next = sky_radiance(next_panorama, uniforms.next_sky, direction, uv);
        // Mix tone-mapped endpoints in linear light so bright panoramas fade evenly.
        let blended = mix(radiance_to_display_linear(color), radiance_to_display_linear(next), uniforms.options.z);
        color = blended / max(vec3<f32>(0.0000001), vec3<f32>(1.0) - blended);
    }
    if uniforms.cloud_layer.x > 0.0 && uniforms.cloud_layer.y > 0.0 {
        color = apply_clouds(color, near.xyz / near.w, direction);
    }
    let horizon = exp(-abs(direction.y) * 8.0) * (1.0 - exp(-uniforms.haze.w * 100.0));
    color = mix(color, display_linear_to_radiance(uniforms.haze.rgb), horizon);
    return vec4<f32>(color, 1.0);
}
