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

fn cloud_density(point: vec3<f32>, base: f32, thickness: f32, detailed: bool) -> f32 {
    let height = (point.y - base) / thickness;
    if height <= 0.0 || height >= 1.0 { return 0.0; }
    let p = point / uniforms.cloud_shape.x
        + vec3<f32>(-uniforms.cloud_shape.y, height * 1.65, -uniforms.cloud_shape.z);
    // Regional coverage breaks up the layer into large formations. Rising lobes
    // form above a relatively flat base, with small turbulent edges.
    let weather = noise_at(vec3<f32>(p.x * 0.25 + 11.0, 18.0, p.z * 0.25 + 7.0));
    let body = noise_at(p + vec3<f32>(9.3, 2.7, 4.5));
    let cloud_top = mix(0.52, 1.0, 0.55 * weather + 0.45 * body);
    let profile = smoothstep(0.0, 0.13, height) * (1.0 - smoothstep(cloud_top * 0.7, cloud_top, height));
    var vapor = mix(body, weather, 0.10);
    if detailed {
        let lobes = noise_at(p * 2.0 + vec3<f32>(4.1, 7.9, 3.2));
        let billows = noise_at(p * 4.0 + vec3<f32>(21.0, 9.0, 2.0));
        vapor = 0.58 * body + 0.24 * lobes + 0.13 * billows + 0.05 * weather;
    }
    let threshold = mix(0.85, 0.25, uniforms.cloud_layer.x) + (0.5 - weather) * 0.28;
    var density = smoothstep(threshold, threshold + 0.23, vapor) * profile;
    if detailed && density > 0.001 {
        let eddies = noise_at(p * 8.0 + vec3<f32>(13.0, 5.0, 17.0));
        let wisps = noise_at(p * 16.0 + vec3<f32>(25.0, 12.0, 3.0));
        let erosion = (0.7 * eddies + 0.3 * wisps) * 0.34;
        density = max(0.0, density - erosion * (1.0 - density));
    }
    return density;
}

fn cloud_sun_visibility(point: vec3<f32>, sun: vec3<f32>, base: f32, thickness: f32, extinction: f32) -> f32 {
    let step_size = min(thickness * 0.27, uniforms.cloud_shape.x * 0.3);
    var depth = 0.0;
    for (var i = 0u; i < 3u; i++) {
        let sample_point = point + sun * (f32(i) + 0.6) * step_size;
        depth += cloud_density(sample_point, base, thickness, false) * step_size;
    }
    return exp(-depth * extinction);
}

fn scattering_phase(cosine: f32) -> f32 {
    // Henyey-Greenstein forward scattering gives sun-facing edges a silver lining.
    let g = 0.55;
    return (1.0 - g * g) / pow(max(1.0 + g * g - 2.0 * g * cosine, 0.01), 1.5);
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

    // Integrate Beer-Lambert extinction and single scattering along the viewing ray.
    let stride = (exit - entry) / 32.0;
    let sun = uniforms.sun.xyz;
    let phase = scattering_phase(dot(direction, sun));
    let daylight = smoothstep(-0.10, 0.19, sun.y);
    let extinction = 6.0 * uniforms.cloud_layer.y / thickness;
    var scattered = vec3<f32>(0.0);
    var transmittance = 1.0;
    for (var i = 0u; i < 32u; i++) {
        let distance = entry + (f32(i) + 0.5) * stride;
        let point = origin + distance * direction;
        let density = cloud_density(point, base, thickness, true);
        if density > 0.001 {
            let height = clamp((point.y - base) / thickness, 0.0, 1.0);
            let ambient = mix(vec3<f32>(0.34, 0.42, 0.57), vec3<f32>(0.92, 1.12, 1.42), height) * uniforms.options.w;
            var direct = vec3<f32>(0.0);
            if daylight > 0.001 {
                let visibility = cloud_sun_visibility(point, sun, base, thickness, extinction);
                direct = vec3<f32>(1.0, 0.90, 0.76) * (1.9 * daylight * visibility * phase);
            }
            let fade = 1.0 - smoothstep(max_distance * 0.55, max_distance, distance);
            let opacity = 1.0 - exp(-density * fade * extinction * stride);
            scattered += transmittance * opacity * (ambient + direct);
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
