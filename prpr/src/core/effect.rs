use super::{Anim, Resource, Tweenable};
use crate::ext::{get_viewport, screen_aspect};
use anyhow::{anyhow, bail, Result};
use macroquad::prelude::*;
use macroquad::texture::RenderTarget;
use miniquad::{RenderPass, UniformType};
use once_cell::sync::Lazy;
use phf::phf_map;
use regex::Regex;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::{collections::HashSet, ops::Range};

static SHADERS: phf::Map<&'static str, &'static str> = phf_map! {
    "chromatic" => include_str!("shaders/chromatic.glsl"),
    "circleBlur" => include_str!("shaders/circle_blur.glsl"),
    "fisheye" => include_str!("shaders/fisheye.glsl"),
    "glitch" => include_str!("shaders/glitch.glsl"),
    "glitch_dog" => include_str!("shaders/glitch_dog.glsl"),
    "grayscale" => include_str!("shaders/grayscale.glsl"),
    "noise" => include_str!("shaders/noise.glsl"),
    "pixel" => include_str!("shaders/pixel.glsl"),
    "radialBlur" => include_str!("shaders/radial_blur.glsl"),
    "shockwave" => include_str!("shaders/shockwave.glsl"),
    "vignette" => include_str!("shaders/vignette.glsl"),
};

static RPE_SHADERS: phf::Map<&'static str, &'static str> = phf_map! {
    "bokeh_pr" => include_str!("shaders/rpe/bokeh_pr.glsl"),
    "burn_pr" => include_str!("shaders/rpe/burn_pr.glsl"),
    "camera_pr" => include_str!("shaders/rpe/camera_pr.glsl"),
    "color_shift_pr" => include_str!("shaders/rpe/color_shift_pr.glsl"),
    "distortion_pr" => include_str!("shaders/rpe/distortion_pr.glsl"),
    "emboss_pr" => include_str!("shaders/rpe/emboss_pr.glsl"),
    "flare_pr" => include_str!("shaders/rpe/flare_pr.glsl"),
    "flip_pr" => include_str!("shaders/rpe/flip_pr.glsl"),
    "flowing_pr" => include_str!("shaders/rpe/flowing_pr.glsl"),
    "fog_pr" => include_str!("shaders/rpe/fog_pr.glsl"),
    "glow_effect_pr" => include_str!("shaders/rpe/glow_effect_pr.glsl"),
    "heat_distortion_pr" => include_str!("shaders/rpe/heat_distortion_pr.glsl"),
    "hologram_pr" => include_str!("shaders/rpe/hologram_pr.glsl"),
    "image_noise_pr" => include_str!("shaders/rpe/image_noise_pr.glsl"),
    "kaleidoscope_pr" => include_str!("shaders/rpe/kaleidoscope_pr.glsl"),
    "lightning_pr" => include_str!("shaders/rpe/lightning_pr.glsl"),
    "liquid_pr" => include_str!("shaders/rpe/liquid_pr.glsl"),
    "neon_pr" => include_str!("shaders/rpe/neon_pr.glsl"),
    "night_vision_pr" => include_str!("shaders/rpe/night_vision_pr.glsl"),
    "oil_painting_pr" => include_str!("shaders/rpe/oil_painting_pr.glsl"),
    "old_tv_pr" => include_str!("shaders/rpe/old_tv_pr.glsl"),
    "rain_pr" => include_str!("shaders/rpe/rain_pr.glsl"),
    "rainbow_pr" => include_str!("shaders/rpe/rainbow_pr.glsl"),
    "rays_pr" => include_str!("shaders/rpe/rays_pr.glsl"),
    "scanline_pr" => include_str!("shaders/rpe/scanline_pr.glsl"),
    "snow_pr" => include_str!("shaders/rpe/snow_pr.glsl"),
    "sobel_pr" => include_str!("shaders/rpe/sobel_pr.glsl"),
    "two_tone_pr" => include_str!("shaders/rpe/two_tone_pr.glsl"),
    "underwater_pr" => include_str!("shaders/rpe/underwater_pr.glsl"),
    "wave_pr" => include_str!("shaders/rpe/wave_pr.glsl"),
};

pub trait UniformValue: Clone + Default {
    const UNIFORM_TYPE: UniformType;
}

impl UniformValue for f32 {
    const UNIFORM_TYPE: UniformType = UniformType::Float1;
}

impl UniformValue for Vec2 {
    const UNIFORM_TYPE: UniformType = UniformType::Float2;
}

impl UniformValue for Vec3 {
    const UNIFORM_TYPE: UniformType = UniformType::Float3;
}

impl UniformValue for Color {
    const UNIFORM_TYPE: UniformType = UniformType::Float4;
}

pub trait Uniform {
    fn uniform_pair(&self) -> (String, UniformType);
    fn set_time(&mut self, t: f64);
    fn apply(&self, material: &Material);
}

impl<T: UniformValue> Uniform for (String, T) {
    fn uniform_pair(&self) -> (String, UniformType) {
        (self.0.clone(), T::UNIFORM_TYPE)
    }

    fn set_time(&mut self, _t: f64) {}

    fn apply(&self, material: &Material) {
        material.set_uniform(&self.0, self.1.clone());
    }
}

impl<T: UniformValue + Tweenable> Uniform for (String, Anim<T>) {
    fn uniform_pair(&self) -> (String, UniformType) {
        (self.0.clone(), T::UNIFORM_TYPE)
    }

    fn set_time(&mut self, t: f64) {
        self.1.set_time(t);
    }

    fn apply(&self, material: &Material) {
        material.set_uniform(&self.0, self.1.now());
    }
}

/// Multi-pass DualKawase bloom used by the official Chapter 9 `official_bloom`
/// LevelEffect pass. The shipped pass is four shaders (luminance prefilter,
/// DualKawase down/up, screen composite); a single fixed-function post pass
/// cannot reproduce its reduced-resolution blur chain, so this runtime keeps
/// its own intermediate render targets and runs the four stages in order.
struct BloomRuntime {
    lum: Material,
    down: Material,
    up: Material,
    composite: Material,
    threshold: f32,
    radius: f32,
    intensity: f32,
    sample_rate: f32,
    iterations: i32,
    brightness: Arc<AtomicU32>,
    targets: RefCell<Vec<RenderTarget>>,
    dim: Cell<(u32, u32)>,
}

fn bloom_pass_into(target: &RenderTarget, material: &Material) {
    let mut gl = unsafe { get_internal_gl() };
    gl.flush();
    gl.quad_gl.render_pass(Some(target.render_pass));
    gl.quad_gl.viewport(None);
    drop(gl);
    let vp = get_viewport();
    let top = if vp.2 > 0 { vp.3 as f32 / vp.2 as f32 } else { 1.0 };
    gl_use_material(*material);
    draw_rectangle(-1.0, -top, 2.0, top * 2.0, WHITE);
    gl_use_default_material();
}

impl BloomRuntime {
    fn new(
        threshold: f32,
        radius: f32,
        intensity: f32,
        sample_rate: f32,
        iterations: i32,
        brightness: Arc<AtomicU32>,
    ) -> Result<Self> {
        let uv = || ("UVScale".to_owned(), UniformType::Float2);
        let lum = load_material(
            VERTEX_SHADER,
            include_str!("shaders/official/official_bloom_lum.glsl"),
            MaterialParams {
                uniforms: vec![uv(), ("bloomThreshold".to_owned(), UniformType::Float1)],
                textures: vec!["screenTexture".to_owned()],
                ..Default::default()
            },
        )?;
        let down = load_material(
            VERTEX_SHADER,
            include_str!("shaders/official/official_bloom_down.glsl"),
            MaterialParams {
                uniforms: vec![
                    uv(),
                    ("texelSize".to_owned(), UniformType::Float2),
                    ("bloomRadius".to_owned(), UniformType::Float1),
                ],
                textures: vec!["screenTexture".to_owned()],
                ..Default::default()
            },
        )?;
        let up = load_material(
            VERTEX_SHADER,
            include_str!("shaders/official/official_bloom_up.glsl"),
            MaterialParams {
                uniforms: vec![
                    uv(),
                    ("texelSize".to_owned(), UniformType::Float2),
                    ("bloomRadius".to_owned(), UniformType::Float1),
                ],
                textures: vec!["screenTexture".to_owned()],
                ..Default::default()
            },
        )?;
        let composite = load_material(
            VERTEX_SHADER,
            include_str!("shaders/official/official_bloom_composite.glsl"),
            MaterialParams {
                uniforms: vec![
                    uv(),
                    ("bloomIntensity".to_owned(), UniformType::Float1),
                    ("bloomColor".to_owned(), UniformType::Float3),
                ],
                textures: vec!["screenTexture".to_owned(), "blurTex".to_owned()],
                ..Default::default()
            },
        )?;
        Ok(Self {
            lum,
            down,
            up,
            composite,
            threshold,
            radius,
            intensity,
            sample_rate,
            iterations,
            brightness,
            targets: RefCell::new(Vec::new()),
            dim: Cell::new((0, 0)),
        })
    }

    fn delete(&self) {
        for target in self.targets.borrow_mut().drain(..) {
            target.delete();
        }
        let mut m = self.lum;
        m.delete();
        let mut m = self.down;
        m.delete();
        let mut m = self.up;
        m.delete();
        let mut m = self.composite;
        m.delete();
    }

    fn ensure_targets(&self, out_w: u32, out_h: u32) {
        let w0 = ((self.sample_rate * out_w as f32) as i64).max(1) as u32;
        let h0 = ((self.sample_rate * out_h as f32) as i64).max(1) as u32;
        if self.dim.get() == (w0, h0) && !self.targets.borrow().is_empty() {
            return;
        }
        let mut targets = self.targets.borrow_mut();
        for target in targets.drain(..) {
            target.delete();
        }
        let iterations = self.iterations.max(1);
        // Stage 0: prefilter target at sampleRate * output size.
        targets.push(render_target(w0, h0));
        // Down-sampling targets: the first keeps the prefilter size, later ones halve.
        let mut cw = w0;
        let mut ch = h0;
        let mut last = (w0, h0);
        for _ in 0..iterations {
            targets.push(render_target(cw, ch));
            last = (cw, ch);
            cw = ((cw + 1) >> 1).max(4);
            ch = ((ch + 1) >> 1).max(4);
        }
        // Up-sampling targets: each doubles the previous size.
        let mut uw = last;
        for _ in 0..(iterations - 1) {
            uw = (uw.0 * 2, uw.1 * 2);
            targets.push(render_target(uw.0, uw.1));
        }
        self.dim.set((w0, h0));
    }

    fn apply(
        &self,
        input: Texture2D,
        out_pass: RenderPass,
        saved_vp: Option<(i32, i32, i32, i32)>,
        global: bool,
        res_aspect: f32,
    ) {
        let out_w = input.width() as u32;
        let out_h = input.height() as u32;
        if out_w == 0 || out_h == 0 {
            return;
        }
        self.ensure_targets(out_w, out_h);
        let targets = self.targets.borrow();
        let iterations = self.iterations.max(1);
        // Luminance prefilter into targets[0].
        self.lum.set_texture("screenTexture", input);
        self.lum.set_uniform("bloomThreshold", self.threshold);
        self.lum.set_uniform("UVScale", vec2(1.0, 1.0));
        bloom_pass_into(&targets[0], &self.lum);

        let mut prev = 0usize;
        for step in 0..iterations {
            let dst = 1 + step as usize;
            if dst >= targets.len() {
                break;
            }
            let prev_tex = targets[prev].texture;
            let (pw, ph) = (prev_tex.width() as f32, prev_tex.height() as f32);
            self.down.set_texture("screenTexture", prev_tex);
            self.down.set_uniform("texelSize", vec2(1.0 / pw.max(1.0), 1.0 / ph.max(1.0)));
            self.down.set_uniform("bloomRadius", self.radius);
            self.down.set_uniform("UVScale", vec2(1.0, 1.0));
            bloom_pass_into(&targets[dst], &self.down);
            prev = dst;
        }
        for step in 0..(iterations - 1) {
            let dst = 1 + iterations as usize + step as usize;
            if dst >= targets.len() {
                break;
            }
            let prev_tex = targets[prev].texture;
            let (pw, ph) = (prev_tex.width() as f32, prev_tex.height() as f32);
            self.up.set_texture("screenTexture", prev_tex);
            self.up.set_uniform("texelSize", vec2(1.0 / pw.max(1.0), 1.0 / ph.max(1.0)));
            self.up.set_uniform("bloomRadius", self.radius);
            self.up.set_uniform("UVScale", vec2(1.0, 1.0));
            bloom_pass_into(&targets[dst], &self.up);
            prev = dst;
        }
        let blur_tex = targets[prev].texture;
        let brightness = f32::from_bits(self.brightness.load(Ordering::Relaxed));
        self.composite.set_texture("screenTexture", input);
        self.composite.set_texture("blurTex", blur_tex);
        self.composite.set_uniform("bloomIntensity", self.intensity);
        self.composite.set_uniform(
            "bloomColor",
            vec3(brightness, brightness, brightness),
        );

        let mut gl = unsafe { get_internal_gl() };
        gl.flush();
        gl.quad_gl.render_pass(Some(out_pass));
        gl.quad_gl.viewport(saved_vp);
        drop(gl);

        let screen_dim = vec2(input.width(), input.height());
        let vp = get_viewport();
        self.composite
            .set_uniform("UVScale", vec2(vp.2 as f32, vp.3 as f32) / screen_dim);
        let top = 1.0 / if global { screen_aspect() } else { res_aspect };
        gl_use_material(self.composite);
        draw_rectangle(-1., -top, 2., top * 2., WHITE);
        gl_use_default_material();
        drop(targets);
    }
}

pub struct Effect {
    time_range: Range<f64>,
    t: f64,
    material: Option<Material>,
    defaults: Vec<Box<dyn Uniform>>,
    uniforms: Vec<Box<dyn Uniform>>,
    extra_textures: Vec<(String, Texture2D)>,
    pub global: bool,
    bloom: Option<BloomRuntime>,
}

impl Effect {
    pub fn get_preset(name: &str) -> Option<&'static str> {
        SHADERS.get(name).copied()
    }

    pub fn get_rpe_preset(name: &str) -> Option<&'static str> {
        RPE_SHADERS.get(name).copied()
    }

    /// Official Phigros LevelEffects passes (verbatim ports).
    pub fn get_official_preset(name: &str) -> Option<&'static str> {
        super::official_fx::shader_source(name)
    }

    pub fn new(time_range: Range<f64>, shader: &str, uniforms: Vec<Box<dyn Uniform>>, global: bool) -> Result<Self> {
        Self::new_with_textures(time_range, shader, uniforms, global, Vec::new())
    }

    pub fn new_with_textures(
        time_range: Range<f64>,
        shader: &str,
        uniforms: Vec<Box<dyn Uniform>>,
        global: bool,
        extra_textures: Vec<(String, Texture2D)>,
    ) -> Result<Self> {
        static DEF_REGEX: Lazy<Regex> = Lazy::new(|| Regex::new(r"uniform\s+(\w+)\s+(\w+);\s+//\s+%([^%]+)%").unwrap());
        let defaults = DEF_REGEX
            .captures_iter(shader)
            .map(|caps| -> Result<Box<dyn Uniform>> {
                let type_name = caps.get(1).unwrap().as_str();
                let name = caps.get(2).unwrap().as_str().to_owned();
                let value = caps.get(3).unwrap().as_str();
                Ok(match type_name {
                    "float" => Box::new((name, value.parse::<f32>()?)),
                    "vec2" => Box::new((name, {
                        let (x, y) = value.split_once(',').ok_or_else(|| anyhow!("Expected x,y"))?;
                        vec2(x.trim().parse()?, y.trim().parse()?)
                    })),
                    "vec3" => {
                        let values: Vec<_> = value.split(',').map(|it| it.trim()).collect();
                        if values.len() != 3 {
                            bail!("Expected x,y,z");
                        }
                        Box::new((name, vec3(values[0].parse()?, values[1].parse()?, values[2].parse()?)))
                    }
                    "vec4" => Box::new((name, {
                        let values: Vec<_> = value.split(',').map(|it| it.trim()).collect();
                        if values.len() != 4 {
                            bail!("Expected r,g,b,a");
                        }
                        Color::new(values[0].parse()?, values[1].parse()?, values[2].parse()?, values[3].parse()?)
                    })),
                    _ => bail!("Unknown type: {type_name}"),
                })
            })
            .collect::<Result<Vec<Box<dyn Uniform>>>>()?;
        let mut ocurred_uniforms = HashSet::new();
        let mut new_uniforms = Vec::new();
        let mut add_uniform = |(name, its_type): (String, UniformType)| {
            if ocurred_uniforms.insert(name.clone()) {
                new_uniforms.push((name, its_type));
            }
        };
        for def in &defaults {
            add_uniform(def.uniform_pair());
        }
        add_uniform(("time".to_owned(), UniformType::Float1));
        add_uniform(("screenSize".to_owned(), UniformType::Float2));
        add_uniform(("UVScale".to_owned(), UniformType::Float2));
        for u in &uniforms {
            add_uniform(u.uniform_pair());
        }
        Ok(Self {
            time_range,
            t: f64::NEG_INFINITY,
            defaults,
            material: Some(load_material(
                VERTEX_SHADER,
                shader,
                MaterialParams {
                    uniforms: new_uniforms,
                    textures: {
                        let mut names = vec!["screenTexture".to_owned()];
                        for (name, _) in &extra_textures {
                            names.push(name.clone());
                        }
                        names
                    },
                    ..Default::default()
                },
            )?),
            uniforms,
            extra_textures,
            global,
            bloom: None,
        })
    }

    /// Official Chapter 9 multi-pass `official_bloom` pass. `uniforms` carries the
    /// animated `bloomBrightness` handle (which writes into `brightness`), while the
    /// remaining bloom settings are constants from the level-effect prefab.
    pub fn new_official_bloom(
        uniforms: Vec<Box<dyn Uniform>>,
        threshold: f32,
        radius: f32,
        intensity: f32,
        sample_rate: f32,
        iterations: i32,
        brightness: Arc<AtomicU32>,
    ) -> Result<Self> {
        Ok(Self {
            time_range: 0.0..f64::INFINITY,
            t: f64::NEG_INFINITY,
            material: None,
            defaults: Vec::new(),
            uniforms,
            extra_textures: Vec::new(),
            global: true,
            bloom: Some(BloomRuntime::new(
                threshold, radius, intensity, sample_rate, iterations, brightness,
            )?),
        })
    }

    pub fn update(&mut self, res: &Resource) {
        let t = res.time;
        self.t = t;
        if self.time_range.contains(&t) {
            for uniform in &mut self.uniforms {
                uniform.set_time(t);
            }
        }
    }

    pub fn render(&self, res: &mut Resource) {
        if !self.time_range.contains(&self.t) {
            return;
        }
        if let Some(bloom) = &self.bloom {
            let target = res.chart_target.as_mut().unwrap();
            target.swap();
            let input = target.old().texture;
            let out_pass = target.output().render_pass;
            let saved_vp = {
                let gl = unsafe { get_internal_gl() };
                gl.quad_gl.get_viewport()
            };
            bloom.apply(input, out_pass, saved_vp, self.global, res.aspect_ratio);
            return;
        }
        let material = self.material.as_ref().unwrap();
        let mut gl = unsafe { get_internal_gl() };
        gl.flush();

        for def in &self.defaults {
            def.apply(material);
        }
        for uniform in &self.uniforms {
            uniform.apply(material);
        }
        material.set_uniform("time", self.t as f32);
        let target = res.chart_target.as_mut().unwrap();
        target.swap();
        let tex = target.old().texture;
        material.set_texture("screenTexture", tex);
        for (name, extra_tex) in &self.extra_textures {
            material.set_texture(name, *extra_tex);
        }
        let screen_dim = vec2(tex.width(), tex.height());
        material.set_uniform("screenSize", screen_dim);
        gl.quad_gl.render_pass(Some(target.output().render_pass));

        let vp = get_viewport();
        material.set_uniform("UVScale", vec2(vp.2 as _, vp.3 as _) / screen_dim);

        gl_use_material(*material);
        let top = 1. / if self.global { screen_aspect() } else { res.aspect_ratio };
        draw_rectangle(-1., -top, 2., top * 2., WHITE);
        gl_use_default_material();
    }
}

impl Drop for Effect {
    fn drop(&mut self) {
        if let Some(material) = &mut self.material {
            material.delete();
        }
        if let Some(bloom) = &self.bloom {
            bloom.delete();
        }
    }
}

const VERTEX_SHADER: &str = r#"#version 100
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
