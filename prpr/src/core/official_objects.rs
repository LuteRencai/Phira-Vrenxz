//! Official Phigros Chapter 9 independent level-effect objects.
//!
//! ReChigros draws these in the scene, over the background and under the play
//! field:
//! - Message: a kaleidoscope backdrop (`KaleidoNormal.png` / `KaleidoCol.png`)
//!   and the white cube-particle field (`MsgCube.png`)
//! - Desultory Signals: the independent additive grid canvas (`DsGrid.png`)
//!
//! The implementation keeps the shipped uniforms, textures and blend modes so
//! the output matches the official client instead of a re-approximation.

use super::official_effects::{DesultoryObjects, MessageObjects};
use super::Resource;
use crate::ext::get_viewport;
use macroquad::prelude::*;
use miniquad::{BlendState, BlendValue, Equation, PipelineParams, UniformType};
use once_cell::sync::Lazy;

const OBJECT_VERTEX_SHADER: &str = r#"#version 100
attribute vec3 position;
attribute vec2 texcoord;
attribute vec4 color0;

varying vec2 uv;

uniform mat4 Model;
uniform mat4 Projection;
uniform vec2 UVScale;

void main() {
    gl_Position = Projection * Model * vec4(position, 1);
    uv = (texcoord - vec2(0.5)) * UVScale + vec2(0.5);
}"#;

const KALEIDO_FRAGMENT: &str = include_str!("shaders/official/official_kaleido.glsl");
const DS_GRID_FRAGMENT: &str = include_str!("shaders/official/official_ds_grid.glsl");

fn decode_flipped(bytes: &[u8], wrap: miniquad::TextureWrap, filter: FilterMode) -> Texture2D {
    let source = image::load_from_memory(bytes)
        .expect("official level-effect object texture")
        .to_rgba8();
    let source = image::imageops::flip_vertical(&source);
    let texture = Texture2D::from_rgba8(
        source.width() as u16,
        source.height() as u16,
        source.as_raw(),
    );
    texture.set_filter(filter);
    texture
        .raw_miniquad_texture_handle()
        .set_wrap(unsafe { get_internal_gl() }.quad_context, wrap);
    texture
}

static KALEIDO_NORMAL: Lazy<Texture2D> = Lazy::new(|| {
    decode_flipped(
        include_bytes!("../../../assets/textures/KaleidoNormal.png"),
        miniquad::TextureWrap::Repeat,
        FilterMode::Linear,
    )
});

static KALEIDO_COL: Lazy<Texture2D> = Lazy::new(|| {
    decode_flipped(
        include_bytes!("../../../assets/textures/KaleidoCol.png"),
        miniquad::TextureWrap::Repeat,
        FilterMode::Linear,
    )
});

static DS_GRID_TEXTURE: Lazy<Texture2D> = Lazy::new(|| {
    decode_flipped(
        include_bytes!("../../../assets/textures/DsGrid.png"),
        miniquad::TextureWrap::Repeat,
        FilterMode::Linear,
    )
});

/// `MsgCube.png` converted like the official loader: the green square is the
/// hard core and the red halo is sampled at 55% brightness; every channel is
/// set to that mask so the particle renders as a soft white cube.
static MSG_CUBE_TEXTURE: Lazy<Texture2D> = Lazy::new(|| {
    let image = image::load_from_memory(include_bytes!("../../../assets/textures/MsgCube.png"))
        .expect("MsgCube.png")
        .to_rgba8();
    let (w, h) = image.dimensions();
    let mut pixels = image.into_raw();
    for px in pixels.chunks_exact_mut(4) {
        let alpha = MessageParticleField::texture_alpha(px[0] as i32, px[1] as i32) as u8;
        px[0] = 255;
        px[1] = 255;
        px[2] = 255;
        px[3] = alpha;
    }
    let texture = Texture2D::from_rgba8(w as u16, h as u16, &pixels);
    texture.set_filter(FilterMode::Linear);
    texture
});

/// Official `DsGridPass::squareSidePixels`: logarithmic width/height match
/// (`matchWidthOrHeight = 0.8`) so the authored square stays square on every
/// aspect ratio.
fn square_side_pixels(width: i32, height: i32) -> f32 {
    let w = width.max(1) as f64;
    let h = height.max(1) as f64;
    let log_w = (w / 1920.0).log2();
    let log_h = (h / 1080.0).log2();
    let log_scale = log_w + (log_h - log_w) * 0.8;
    (2000.0 * 2.0f64.powf(log_scale)) as f32
}

fn create_kaleido_material() -> Option<Material> {
    let premul = BlendState::new(
        Equation::Add,
        miniquad::BlendFactor::One,
        miniquad::BlendFactor::OneMinusValue(BlendValue::SourceAlpha),
    );
    let params = MaterialParams {
        pipeline_params: PipelineParams {
            color_blend: Some(premul),
            alpha_blend: Some(premul),
            ..Default::default()
        },
        uniforms: vec![
            ("UVScale".to_owned(), UniformType::Float2),
            ("time".to_owned(), UniformType::Float1),
            ("colorMixStrength".to_owned(), UniformType::Float1),
            ("vertexColor".to_owned(), UniformType::Float4),
        ],
        textures: vec!["normalTex".to_owned(), "transMap".to_owned()],
    };
    match load_material(OBJECT_VERTEX_SHADER, KALEIDO_FRAGMENT, params) {
        Ok(material) => Some(material),
        Err(err) => {
            tracing::warn!("official_kaleido material failed: {err:?}");
            None
        }
    }
}

fn create_ds_grid_material() -> Option<Material> {
    let additive = BlendState::new(
        Equation::Add,
        miniquad::BlendFactor::Value(BlendValue::SourceAlpha),
        miniquad::BlendFactor::One,
    );
    let params = MaterialParams {
        pipeline_params: PipelineParams {
            color_blend: Some(additive),
            alpha_blend: Some(BlendState::new(
                Equation::Add,
                miniquad::BlendFactor::Zero,
                miniquad::BlendFactor::One,
            )),
            ..Default::default()
        },
        uniforms: vec![
            ("UVScale".to_owned(), UniformType::Float2),
            ("time".to_owned(), UniformType::Float1),
            ("texST".to_owned(), UniformType::Float2),
            ("gridColor".to_owned(), UniformType::Float3),
            ("gridBrightness".to_owned(), UniformType::Float1),
            ("bloomColor".to_owned(), UniformType::Float3),
            ("bloomBrightness".to_owned(), UniformType::Float1),
            ("scaleSpeed".to_owned(), UniformType::Float1),
            ("vertexColor".to_owned(), UniformType::Float4),
        ],
        textures: vec!["gridTex".to_owned()],
    };
    match load_material(OBJECT_VERTEX_SHADER, DS_GRID_FRAGMENT, params) {
        Ok(material) => Some(material),
        Err(err) => {
            tracing::warn!("official_ds_grid material failed: {err:?}");
            None
        }
    }
}

/// Rust port of ReChigros' `MessageParticleField` (verbatim constants/curve).
pub struct MessageParticleField {
    particles: Vec<Particle>,
    count: usize,
    emit_carry: f32,
    random_state: u32,
}

#[derive(Clone, Copy, Default)]
struct Particle {
    world_x: f32,
    y: f32,
    velocity_y: f32,
    size: f32,
    age: f32,
    top: bool,
}

impl MessageParticleField {
    pub const UNITS: f32 = 10.0;
    pub const EMIT_RATE: f32 = 10.0;
    pub const LIFE_SEC: f32 = 10.0;
    pub const BOX_HALF_WIDTH: f32 = 12.5;
    pub const BOX_HEIGHT: f32 = 4.5;
    pub const BOX_NEAR: f32 = 3.75;
    pub const MAX_PARTICLES: usize = 512;

    pub fn new() -> Self {
        Self {
            particles: Vec::new(),
            count: 0,
            emit_carry: 0.0,
            random_state: 0x9E37_79B9,
        }
    }

    pub fn reset(&mut self) {
        self.count = 0;
        self.emit_carry = 0.0;
        self.random_state = 0x9E37_79B9;
    }

    fn next_float(&mut self) -> f32 {
        // Deterministic xorshift so the field is reproducible across runs/platforms.
        let mut x = self.random_state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.random_state = x;
        (x & 0x00FF_FFFF) as f32 / 0x0100_0000 as f32
    }

    fn spawn_one(&mut self) {
        let mut slot = self.count;
        for index in 0..self.count {
            if self.particles[index].age >= Self::LIFE_SEC {
                slot = index;
                break;
            }
        }
        if slot >= Self::MAX_PARTICLES {
            return;
        }
        let full_size = 0.5 / Self::UNITS;
        let speed_min = 0.5 * 0.5 / Self::UNITS;
        let speed_max = 0.5 * 2.0 / Self::UNITS;
        let top = self.next_float() < 0.5;
        let world_y = Self::BOX_NEAR + Self::BOX_HEIGHT * self.next_float();
        let y = if top {
            0.5 - world_y / Self::UNITS
        } else {
            0.5 + world_y / Self::UNITS
        };
        let world_x = -Self::BOX_HALF_WIDTH + 2.0 * Self::BOX_HALF_WIDTH * self.next_float();
        let speed = speed_min + (speed_max - speed_min) * self.next_float();
        let velocity_y = if top { speed } else { -speed };
        if self.particles.len() <= slot {
            self.particles.resize_with(slot + 1, Particle::default);
        }
        self.particles[slot] = Particle {
            world_x,
            y,
            velocity_y,
            size: full_size,
            age: 0.0,
            top,
        };
        self.count = self.count.max(slot + 1);
    }

    pub fn size_curve(progress: f32) -> f32 {
        let u = progress.clamp(0.0, 1.0);
        if u <= 0.0 {
            return 0.0;
        }
        if u >= 1.0 {
            return 1.0;
        }
        let u2 = u * u;
        let u3 = u2 * u;
        let h10 = u3 - 2.0 * u2 + u;
        let h01 = -2.0 * u3 + 3.0 * u2;
        let h11 = u3 - u2;
        let value = h10 * 3.6587481 + h01 + h11 * 0.23306048;
        value.clamp(0.0, 1.0)
    }

    pub fn texture_alpha(red: i32, green: i32) -> i32 {
        let core = green.clamp(0, 255);
        let halo = ((red * 55 + 50) / 100).clamp(0, 255);
        core.max(halo)
    }

    pub fn band_alpha(particle: &Particle, band_width: f32) -> f32 {
        let hide_position = 0.5 + band_width * 0.5;
        let screen_y_up = 1.0 - particle.y;
        let t = if particle.top {
            ((screen_y_up - hide_position) / 0.1).clamp(0.0, 1.0)
        } else {
            ((screen_y_up - (1.0 - hide_position - 0.1)) / 0.1).clamp(0.0, 1.0)
        };
        let smooth = t * t * (3.0 - 2.0 * t);
        if particle.top {
            smooth
        } else {
            1.0 - smooth
        }
    }

    pub fn size_at(&self, particle: &Particle) -> f32 {
        particle.size * Self::size_curve((particle.age / Self::LIFE_SEC).clamp(0.0, 1.0))
    }

    pub fn update(&mut self, delta_time_sec: f32, band_width: f32) {
        if !(delta_time_sec > 0.0) {
            return;
        }
        self.emit_carry += delta_time_sec * Self::EMIT_RATE * 2.0;
        while self.emit_carry >= 1.0 {
            self.emit_carry -= 1.0;
            self.spawn_one();
        }
        let field_accel = 5.0 / Self::UNITS;
        let force_accel = 0.5 / Self::UNITS;
        let field_drag = 0.8;
        let field_half_width = 7.5;
        let field_half_height = 1.5 * band_width.max(0.0);
        for index in 0..self.count {
            let particle = &mut self.particles[index];
            particle.age += delta_time_sec;
            let towards_centre = if particle.top { 1.0 } else { -1.0 };
            particle.velocity_y += towards_centre * force_accel * delta_time_sec;
            let world_y = (0.5 - particle.y) * Self::UNITS;
            if field_half_height > 0.0
                && world_y.abs() < field_half_height
                && particle.world_x.abs() < field_half_width
            {
                particle.velocity_y += towards_centre * field_accel * delta_time_sec;
                let drag = field_drag
                    * Self::size_at_for(particle)
                    * Self::UNITS
                    * delta_time_sec;
                particle.velocity_y *= 1.0 / (1.0 + drag);
            }
            particle.y += particle.velocity_y * delta_time_sec;
        }
    }

    fn size_at_for(particle: &Particle) -> f32 {
        particle.size * Self::size_curve((particle.age / Self::LIFE_SEC).clamp(0.0, 1.0))
    }
}

impl Default for MessageParticleField {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Default)]
pub struct OfficialObjectRenderer {
    kaleido_material: Option<Material>,
    ds_grid_material: Option<Material>,
    particles: Option<MessageParticleField>,
    particle_last_sec: f64,
}

impl OfficialObjectRenderer {
    pub fn new() -> Self {
        Self {
            kaleido_material: None,
            ds_grid_material: None,
            particles: None,
            particle_last_sec: -1.0,
        }
    }

    fn ensure_kaleido(&mut self) -> Option<Material> {
        if self.kaleido_material.is_none() {
            self.kaleido_material = create_kaleido_material();
        }
        self.kaleido_material
    }

    fn ensure_ds_grid(&mut self) -> Option<Material> {
        if self.ds_grid_material.is_none() {
            self.ds_grid_material = create_ds_grid_material();
        }
        self.ds_grid_material
    }

    /// Draws the official object layer into the current chart target (used
    /// before `Chart::render`, so notes and judge lines stay on top).
    pub fn draw(
        &mut self,
        message: Option<&MessageObjects>,
        desultory: Option<&DesultoryObjects>,
        res: &mut Resource,
    ) {
        let aspect = res.aspect_ratio.max(0.01);
        let top = 1.0 / aspect;
        let t = res.time;

        if let Some(msg) = message {
            // Kaleido backdrop first: it darkens the art behind the particle layer.
            let bg_alpha = msg.bg_alpha(t);
            if bg_alpha > 0.001 {
                if let Some(mat) = self.ensure_kaleido() {
                    let mix = msg.kaleido_mix(t);
                    let mut gl = unsafe { get_internal_gl() };
                    gl.flush();
                    mat.set_uniform("UVScale", vec2(1.0, 1.0));
                    mat.set_uniform("time", t as f32);
                    mat.set_uniform("colorMixStrength", mix);
                    mat.set_uniform("vertexColor", vec4(0.0, 0.0, 0.0, bg_alpha.min(1.0)));
                    mat.set_texture("normalTex", *KALEIDO_NORMAL);
                    mat.set_texture("transMap", *KALEIDO_COL);
                    gl_use_material(mat);
                    draw_rectangle(-1.0, -top, 2.0, top * 2.0, WHITE);
                    gl_use_default_material();
                }
            }

            // White cube particles: advance on the chart clock and idle until
            // the level's particle start time.
            let start_time = msg.particle_start_time();
            if start_time < 0.0 || t >= start_time as f64 {
                let band_width = msg.band_width(t);
                let delta = if self.particle_last_sec < 0.0 {
                    0.0
                } else {
                    t - self.particle_last_sec
                };
                self.particle_last_sec = t;
                let field = self.particles.get_or_insert_with(MessageParticleField::new);
                if delta > 0.0 && delta <= 0.5 {
                    field.update(delta as f32, band_width);
                }
                let vp = get_viewport();
                let stage_height_px = vp.3.max(1) as f32;
                let stage_height_chart = 2.0 * top;
                for particle in field.particles.iter().take(field.count) {
                    if particle.age >= MessageParticleField::LIFE_SEC {
                        continue;
                    }
                    let alpha = MessageParticleField::band_alpha(particle, band_width);
                    if !(alpha > 0.004) {
                        continue;
                    }
                    let size_frac = field.size_at(particle);
                    let size_px = size_frac * stage_height_px;
                    if !(size_px > 0.5) {
                        continue;
                    }
                    let size = size_frac * stage_height_chart;
                    // World x spans the play-field width; uv y runs down the stage.
                    let x = particle.world_x / MessageParticleField::UNITS * stage_height_chart;
                    let y = -top + particle.y * stage_height_chart;
                    draw_texture_ex(
                        *MSG_CUBE_TEXTURE,
                        x,
                        y,
                        Color::new(1.0, 1.0, 1.0, alpha),
                        DrawTextureParams {
                            dest_size: Some(vec2(size, size)),
                            ..Default::default()
                        },
                    );
                }
            } else {
                self.particle_last_sec = -1.0;
                if let Some(field) = &mut self.particles {
                    field.reset();
                }
            }
        }

        if let Some(ds) = desultory {
            let opacity = ds.grid_opacity(t);
            if opacity > 0.001 {
                if let Some(mat) = self.ensure_ds_grid() {
                    let vp = get_viewport();
                    let side_px = square_side_pixels(vp.2, vp.3);
                    let side_chart = 2.0 * side_px / vp.2.max(1) as f32;
                    let half = side_chart * 0.5;
                    let frozen = t >= ds.freeze_time() as f64;
                    let mut gl = unsafe { get_internal_gl() };
                    gl.flush();
                    mat.set_uniform("UVScale", vec2(1.0, 1.0));
                    mat.set_uniform("time", t as f32 + 0.285);
                    mat.set_uniform("texST", vec2(10.0, 10.0));
                    mat.set_uniform("gridColor", vec3(0.8066038, 0.990657, 1.0));
                    mat.set_uniform("gridBrightness", 0.57_f32);
                    mat.set_uniform("bloomColor", vec3(0.514151, 0.5749958, 1.0));
                    mat.set_uniform("bloomBrightness", 0.59_f32);
                    mat.set_uniform("scaleSpeed", if frozen { 0.0 } else { 1.0 });
                    mat.set_uniform("vertexColor", vec4(1.0, 1.0, 1.0, opacity));
                    mat.set_texture("gridTex", *DS_GRID_TEXTURE);
                    gl_use_material(mat);
                    draw_rectangle(-half, -half, side_chart, side_chart, WHITE);
                    gl_use_default_material();
                }
            }
        }
    }
}
