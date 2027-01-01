//! Official Phigros LevelEffects shader presets.
//!
//! These are verbatim ports of the shipped Unity post-process shaders. The GLSL
//! sources live under `shaders/official/` and the sampler inputs they need are
//! shipped as the original textures extracted from the game package
//! (`assets/textures/`), because the effects are composited exactly like the
//! official client instead of being re-approximated with generic shaders.
//!
//! Unlike the generic `vignette` / `fisheye` presets, every pass here is bounded:
//! the uniforms are the ones the game wrote, so there is no division by a
//! progress value that can reach zero.

use macroquad::prelude::*;
use once_cell::sync::Lazy;

/// Shader source for one official pass, or `None` when the name is not a ported
/// official pass.
pub fn shader_source(name: &str) -> Option<&'static str> {
    Some(match name {
        "official_rgb_shift" => include_str!("shaders/official/official_rgb_shift.glsl"),
        "official_glitch" => include_str!("shaders/official/official_glitch.glsl"),
        "official_glitch_dog" => include_str!("shaders/official/official_glitch_dog.glsl"),
        "official_lens_distortion" => {
            include_str!("shaders/official/official_lens_distortion.glsl")
        }
        "official_dimension_slash" => {
            include_str!("shaders/official/official_dimension_slash.glsl")
        }
        "official_vignette_plus" => include_str!("shaders/official/official_vignette_plus.glsl"),
        "official_esc" => include_str!("shaders/official/official_esc.glsl"),
        "official_light_band" => include_str!("shaders/official/official_light_band.glsl"),
        "official_simple_vignette" => {
            include_str!("shaders/official/official_simple_vignette.glsl")
        }
        "official_bloom_lum" => include_str!("shaders/official/official_bloom_lum.glsl"),
        "official_bloom_down" => include_str!("shaders/official/official_bloom_down.glsl"),
        "official_bloom_up" => include_str!("shaders/official/official_bloom_up.glsl"),
        "official_bloom_composite" => {
            include_str!("shaders/official/official_bloom_composite.glsl")
        }
        "official_vignette_noise" => {
            include_str!("shaders/official/official_vignette_noise.glsl")
        }
        _ => return None,
    })
}

fn decode(bytes: &[u8], wrap: miniquad::TextureWrap, filter: FilterMode) -> Texture2D {
    let source = image::load_from_memory(bytes)
        .expect("official level-effect texture")
        .to_rgba8();
    // Exported PNG rows are top-down while Unity samples these with (0,0) at the
    // bottom-left, and macroquad uploads the bytes unchanged.
    let source = image::imageops::flip_vertical(&source);
    let texture = Texture2D::from_rgba8(source.width() as u16, source.height() as u16, source.as_raw());
    texture.set_filter(filter);
    texture
        .raw_miniquad_texture_handle()
        .set_wrap(unsafe { get_internal_gl() }.quad_context, wrap);
    texture
}

static GLITCH_MAP: Lazy<Texture2D> = Lazy::new(|| {
    decode(
        include_bytes!("../../../assets/textures/GlitchMap.png"),
        miniquad::TextureWrap::Repeat,
        FilterMode::Nearest,
    )
});

static DISPLACE_MAP: Lazy<Texture2D> = Lazy::new(|| {
    decode(
        include_bytes!("../../../assets/textures/DisplaceMap.png"),
        miniquad::TextureWrap::Repeat,
        FilterMode::Linear,
    )
});

/// 11 noise layers stacked vertically (1024 x 11264) — the ES2 stand-in for the
/// `sampler2DArray` the official shader samples.
static WIRE_NOISE: Lazy<Texture2D> = Lazy::new(|| {
    decode(
        include_bytes!("../../../assets/textures/WireNoise.png"),
        miniquad::TextureWrap::Repeat,
        FilterMode::Linear,
    )
});

static POINT_NOISE: Lazy<Texture2D> = Lazy::new(|| {
    decode(
        include_bytes!("../../../assets/textures/PointNoise.png"),
        miniquad::TextureWrap::Repeat,
        FilterMode::Linear,
    )
});

/// Sampler inputs one pass needs, in the order the shader declares them.
pub fn textures(name: &str) -> Vec<(String, Texture2D)> {
    match name {
        "official_glitch" => vec![("glitchMap".to_owned(), *GLITCH_MAP)],
        "official_glitch_dog" => vec![
            ("wireNoise".to_owned(), *WIRE_NOISE),
            ("displaceMap".to_owned(), *DISPLACE_MAP),
            ("glitchDogMap".to_owned(), *GLITCH_MAP),
        ],
        // VignettePlus only samples the noise texture when
        // `vignetteNoiseBrightness > 0`; the sampler still has to be bound.
        "official_vignette_plus" => vec![("noiseCol".to_owned(), *POINT_NOISE)],
        _ => Vec::new(),
    }
}

/// Atlas geometry for the GLSL-ES2 `wireNoise` stand-in: (1/w, 1/h) of the
/// 1024x11264 atlas plus the layer count.
pub const WIRE_NOISE_TEXEL_SIZE: (f32, f32) = (1.0 / 1024.0, 1.0 / 11264.0);
pub const WIRE_NOISE_FRAMES: f32 = 11.0;

