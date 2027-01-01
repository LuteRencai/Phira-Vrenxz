//! Official Phigros Chapter 9 Phase 2 level effects (异象).
//!
//! ReChigros ships the official level-effect prefab table
//! (`assets/official_effects/chapter9_phase2.json`, verbatim keyframes) and
//! selects an effect by the MD5 of the chart bytes with BOM and ASCII whitespace
//! stripped. This module ports that selection and builds the same pass chains
//! with the ported official shaders in `shaders/official/`.
//!
//! Unlike ReChigros' story-mode gate, Phira-Vrenxz has no story mode, so an
//! effect is applied whenever the official chart digest matches.

use super::{Effect, Uniform};
use macroquad::prelude::*;
use miniquad::UniformType;
use once_cell::sync::Lazy;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// 官方异象表已从明文 assets 移入 Resources/，加密内嵌在 `res_assets.pak` 里，运行时内存解密读取。
fn chapter9_json() -> &'static str {
    static JSON: once_cell::sync::OnceCell<String> = once_cell::sync::OnceCell::new();
    JSON.get_or_init(|| {
        let bytes = crate::pack::resource("official_effects/chapter9_phase2.json")
            .expect("official_effects/chapter9_phase2.json missing from encrypted resources pack");
        std::str::from_utf8(bytes).expect("chapter9_phase2.json is not UTF-8").to_owned()
    })
}

/// Official chart digest whitelist → level-effect name.
const WHITELIST: &[(&str, &str)] = &[
    // Ametrine: HD and IN only.
    ("677a9fabbca76601c9396acead104998", "AmetrineLevelMod"),
    ("76c0b07d551279f2b1373826775355fb", "AmetrineLevelMod"),
    // ハテ (Hate): EZ / HD / IN (two revisions) / AT (two revisions).
    ("a6d16947bc37ff769f080c3eab7585ce", "HateLevelEffects"),
    ("d51d9c8acc069db2e2119cd951785b20", "HateLevelEffects"),
    ("26e295e34d33e93660c69fe09e2c48b4", "HateLevelEffects"),
    ("08b9a461140cabd32f79a8bb66077ef2", "HateLevelEffects"),
    ("989b0590a0f4e105ae3cbd81989b7a33", "HateLevelEffects"),
    ("f3b89cfaaf87dd48c5db5bd6c14bc5a9", "HateLevelEffects"),
    // Desultory Signals.
    ("68d8b27ffc34007d6a01a4aa98faff1e", "DesultorySignalsLevelEffects"),
    ("d6d016913f5c54dbe781f1522cb5487e", "DesultorySignalsLevelEffects"),
    ("ab3c6079a43fa46ae4aa25fa147d51ee", "DesultorySignalsLevelEffects"),
    ("12bead3b4e916404ad89eaa2d632561b", "DesultorySignalsLevelEffects"),
    ("cbbaaed13fbe0b84622a8696317b2786", "DesultorySignalsLevelEffects"),
    // Message SP (both revisions).
    ("8d5072369f4e120775a469e7541dd9e8", "MessageLevelEffects"),
    ("fa446d4a2229be9431748505a3a8e11f", "MessageLevelEffects"),
];

static TABLE: Lazy<Value> =
    Lazy::new(|| serde_json::from_str(chapter9_json()).expect("official chapter9 effect table"));

/// Result of matching a chart against the official level-effect table.
pub struct OfficialEffect {
    pub effects: Vec<Effect>,
    pub hide_hud: bool,
    pub ametrine: Option<AmetrineState>,
    pub effect_name: &'static str,
    pub objects: OfficialObjects,
}

/// Official scene objects that sit under the play field (not post-process passes).
pub enum OfficialObjects {
    None,
    Message(MessageObjects),
    DesultorySignals(DesultoryObjects),
}

/// Message level-object tracks: kaleido backdrop + cube particle field.
pub struct MessageObjects {
    bg_alpha: Option<Vec<Key>>,
    kaleido_mix: Option<Vec<Key>>,
    band_width: Option<Vec<Key>>,
    particle_start_time: f32,
}

impl MessageObjects {
    pub fn bg_alpha(&self, t: f64) -> f32 {
        self.bg_alpha
            .as_deref()
            .map(|keys| eval_track(keys, t) as f32)
            .unwrap_or(0.0)
    }

    pub fn kaleido_mix(&self, t: f64) -> f32 {
        self.kaleido_mix
            .as_deref()
            .map(|keys| eval_track(keys, t) as f32)
            .unwrap_or(0.0)
    }

    pub fn band_width(&self, t: f64) -> f32 {
        self.band_width
            .as_deref()
            .map(|keys| eval_track(keys, t) as f32)
            .unwrap_or(0.0)
    }

    pub fn particle_start_time(&self) -> f32 {
        self.particle_start_time
    }
}

/// Desultory Signals level-object tracks: independent grid canvas.
pub struct DesultoryObjects {
    grid_opacity: Option<Vec<Key>>,
    freeze_time: f32,
}

impl DesultoryObjects {
    pub fn grid_opacity(&self, t: f64) -> f32 {
        self.grid_opacity
            .as_deref()
            .map(|keys| eval_track(keys, t) as f32)
            .unwrap_or(0.0)
    }

    pub fn freeze_time(&self) -> f32 {
        self.freeze_time
    }
}

/// Failure latch + fade state for the Ametrine challenge vignette.
#[derive(Clone)]
pub struct AmetrineState {
    inner: Arc<AmetrineInner>,
}

struct AmetrineInner {
    failed: AtomicBool,
    current_bits: AtomicU32,
    last_t: Mutex<Option<f64>>,
    start: f64,
    end: f64,
    target: f32,
}

impl AmetrineState {
    fn new(start: f64, end: f64, target: f32) -> Self {
        Self {
            inner: Arc::new(AmetrineInner {
                failed: AtomicBool::new(false),
                current_bits: AtomicU32::new(0.0f32.to_bits()),
                last_t: Mutex::new(None),
                start,
                end,
                target,
            }),
        }
    }

    /// Marks the challenge failed (Bad or Miss inside the event window).
    pub fn fail(&self) {
        self.inner.failed.store(true, Ordering::Relaxed);
    }

    pub fn reset(&self) {
        self.inner.failed.store(false, Ordering::Relaxed);
        self.inner
            .current_bits
            .store(0.0f32.to_bits(), Ordering::Relaxed);
        if let Ok(mut last) = self.inner.last_t.lock() {
            *last = None;
        }
    }

    pub fn in_window(&self, t: f64) -> bool {
        t >= self.inner.start && t <= self.inner.end
    }

    /// Advances the 2-second linear fade and returns the current darkness.
    fn tick(&self, t: f64) -> f32 {
        let dt = {
            let mut last = match self.inner.last_t.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let dt = match *last {
                Some(prev) => (t - prev).clamp(0.0, 0.25),
                None => 0.0,
            };
            *last = Some(t);
            dt
        };
        let failed = self.inner.failed.load(Ordering::Relaxed);
        let in_window = t >= self.inner.start && t <= self.inner.end;
        let want = if in_window {
            self.inner.target
        } else if t > self.inner.end && !failed {
            0.0
        } else if t > self.inner.end && failed {
            self.inner.target
        } else {
            0.0
        };
        let step = (dt as f32) / 2.0;
        let mut current = f32::from_bits(self.inner.current_bits.load(Ordering::Relaxed));
        if current < want {
            current = (current + step).min(want);
        } else if current > want {
            current = (current - step).max(want);
        }
        self.inner
            .current_bits
            .store(current.to_bits(), Ordering::Relaxed);
        current
    }
}

/// Checks the chart bytes against the official whitelist and builds its passes.
/// Returns `None` for non-official charts (or charts not in the whitelist).
pub fn for_chart(chart_bytes: &[u8]) -> Option<OfficialEffect> {
    let digest = normalized_digest(chart_bytes);
    let effect_name = WHITELIST
        .iter()
        .find(|(d, _)| *d == digest)
        .map(|(_, name)| *name)?;
    let hide_hud = matches!(
        effect_name,
        "HateLevelEffects" | "DesultorySignalsLevelEffects" | "MessageLevelEffects"
    );
    let data = TABLE.get("effects")?.get(effect_name)?;
    let mut ametrine = None;
    let effects = match effect_name {
        "HateLevelEffects" => build_hate(data),
        "DesultorySignalsLevelEffects" => build_desultory(data),
        "MessageLevelEffects" => build_message(data),
        "AmetrineLevelMod" => {
            let (effects, state) = build_ametrine(data);
            ametrine = Some(state);
            effects
        }
        _ => Vec::new(),
    };
    if effects.is_empty() && ametrine.is_none() {
        return None;
    }
    let objects = match effect_name {
        "MessageLevelEffects" => OfficialObjects::Message(MessageObjects {
            bg_alpha: track_keys(data, "bgAlpha"),
            kaleido_mix: track_keys(data, "kaleidoMix"),
            band_width: track_keys(data, "bandWidth"),
            particle_start_time: scalar_float(data, "particleStartTime", -1.0),
        }),
        "DesultorySignalsLevelEffects" => OfficialObjects::DesultorySignals(DesultoryObjects {
            grid_opacity: track_keys(data, "gridOpacity"),
            freeze_time: scalar_float(data, "freezeTime", 3.4e38),
        }),
        _ => OfficialObjects::None,
    };
    tracing::info!(
        "official level effect `{effect_name}`: {} passes, hide_hud={hide_hud}",
        effects.len()
    );
    Some(OfficialEffect {
        effects,
        hide_hud,
        ametrine,
        effect_name,
        objects,
    })
}

// ---------------------------------------------------------------------------
// MD5 (RFC 1321) over BOM/whitespace-stripped chart bytes
// ---------------------------------------------------------------------------

fn normalized_digest(bytes: &[u8]) -> String {
    let start = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        3
    } else {
        0
    };
    let mut filtered = Vec::with_capacity(bytes.len());
    for &b in &bytes[start..] {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0c | 0x0b) {
            continue;
        }
        filtered.push(b);
    }
    md5_hex(&filtered)
}

#[rustfmt::skip]
const MD5_K: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

#[rustfmt::skip]
const MD5_S: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
    5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
    4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
    6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

fn md5_hex(data: &[u8]) -> String {
    let mut a0: u32 = 0x67452301;
    let mut b0: u32 = 0xefcdab89;
    let mut c0: u32 = 0x98badcfe;
    let mut d0: u32 = 0x10325476;
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (i, w) in m.iter_mut().enumerate() {
            *w = u32::from_le_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = if i < 16 {
                ((b & c) | (!b & d), i)
            } else if i < 32 {
                ((d & b) | (!d & c), (5 * i + 1) % 16)
            } else if i < 48 {
                (b ^ c ^ d, (3 * i + 5) % 16)
            } else {
                (c ^ (b | !d), (7 * i) % 16)
            };
            let tmp = d;
            d = c;
            c = b;
            let x = a.wrapping_add(f).wrapping_add(MD5_K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(x.rotate_left(MD5_S[i]));
            a = tmp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = String::with_capacity(32);
    for w in [a0, b0, c0, d0] {
        for byte in w.to_le_bytes() {
            out.push_str(&format!("{byte:02x}"));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Keyframes / easing
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct Key {
    t: f64,
    v: f64,
    stepping: bool,
    sv: f64,
    ev: f64,
    ease: i32,
    curve: [f32; 4],
}

#[derive(Clone, Debug, Default)]
struct SlashKey {
    t: f64,
    x: f64,
    y: f64,
    ld: f64,
    sd: f64,
}

fn num(item: &Value, name: &str, fallback: f64) -> f64 {
    item.get(name).and_then(|v| v.as_f64()).unwrap_or(fallback)
}

fn parse_keys(value: &Value) -> Vec<Key> {
    let Some(list) = value.as_array() else {
        return Vec::new();
    };
    list.iter()
        .filter(|item| item.is_object())
        .map(|item| {
            let mut curve = [0.0f32; 4];
            if let Some(arr) = item.get("c").and_then(|v| v.as_array()) {
                for (i, c) in arr.iter().take(4).enumerate() {
                    curve[i] = c.as_f64().unwrap_or(0.0) as f32;
                }
            }
            Key {
                t: num(item, "t", 0.0),
                v: num(item, "v", 0.0),
                stepping: num(item, "s", 0.0) != 0.0,
                ev: num(item, "ev", 0.0),
                sv: num(item, "sv", 0.0),
                ease: num(item, "e", 0.0) as i32,
                curve,
            }
        })
        .collect()
}

fn parse_slash_keys(value: &Value) -> Vec<SlashKey> {
    let Some(list) = value.as_array() else {
        return Vec::new();
    };
    list.iter()
        .filter(|item| item.is_object())
        .map(|item| SlashKey {
            t: num(item, "t", 0.0),
            x: num(item, "x", 0.0),
            y: num(item, "y", 0.0),
            ld: num(item, "ld", 0.0),
            sd: num(item, "sd", 0.0),
        })
        .collect()
}

fn key_start(key: &Key) -> f64 {
    if key.stepping {
        key.sv
    } else {
        key.v
    }
}

fn key_end(key: &Key) -> f64 {
    if key.stepping {
        key.ev
    } else {
        key.v
    }
}

fn bezier01(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    let sample = |a: f64, b: f64, c: f64, u: f64| ((a * u + b) * u + c) * u;
    let cx = 3.0 * x1;
    let bx = 3.0 * (x2 - x1) - cx;
    let ax = 1.0 - cx - bx;
    let cy = 3.0 * y1;
    let by = 3.0 * (y2 - y1) - cy;
    let ay = 1.0 - cy - by;
    let mut u = x;
    for _ in 0..8 {
        let error = sample(ax, bx, cx, u) - x;
        if error.abs() < 1.0e-6 {
            return sample(ay, by, cy, u);
        }
        let slope = (3.0 * ax * u + 2.0 * bx) * u + cx;
        if slope.abs() < 1.0e-6 {
            break;
        }
        u = (u - error / slope).clamp(0.0, 1.0);
    }
    let (mut low, mut high) = (0.0, 1.0);
    u = x;
    for _ in 0..24 {
        let error = sample(ax, bx, cx, u) - x;
        if error.abs() < 1.0e-6 {
            break;
        }
        if error > 0.0 {
            high = u;
        } else {
            low = u;
        }
        u = (low + high) * 0.5;
    }
    sample(ay, by, cy, u)
}

fn ease_eval(ease: i32, t: f64, curve: &[f32; 4]) -> f64 {
    if !t.is_finite() {
        return 0.0;
    }
    if t <= 0.0 {
        return if ease == 14 { 1.0 } else { 0.0 };
    }
    if t >= 1.0 {
        return if ease == 13 { 0.0 } else { 1.0 };
    }
    if ease == 13 {
        return 0.0;
    }
    if ease == 14 {
        return 1.0;
    }
    if ease == 15 && curve[0] > 0.0 {
        let c0 = curve[0] as f64;
        return bezier01(
            c0,
            curve[1] as f64 * c0,
            1.0 - curve[2] as f64,
            1.0 - curve[3] as f64 * curve[2] as f64,
            t,
        );
    }
    let id = if (0..=12).contains(&ease) {
        (ease + 2) as usize
    } else {
        2
    };
    (crate::core::TWEEN_FUNCTIONS[id])(t as f32) as f64
}

fn eval_track(keys: &[Key], time: f64) -> f64 {
    if keys.is_empty() {
        return 0.0;
    }
    if time < keys[0].t {
        return key_end(&keys[0]);
    }
    let mut index = 0usize;
    for (i, key) in keys.iter().enumerate() {
        if key.t <= time {
            index = i;
        } else {
            break;
        }
    }
    if index >= keys.len() - 1 {
        return key_start(&keys[index]);
    }
    let current = &keys[index];
    let next = &keys[index + 1];
    let span = next.t - current.t;
    let progress = if span.abs() < 1.0e-6 {
        1.0
    } else {
        (time - current.t) / span
    };
    let eased = ease_eval(current.ease, progress, &current.curve);
    let a = key_start(current);
    let b = key_end(next);
    a + (b - a) * eased
}

// ---------------------------------------------------------------------------
// Uniforms
// ---------------------------------------------------------------------------

/// Evaluates a raw official keyframe track every frame with the exact prefab
/// easing rules (including Zero=13 / One=14 / AnimationCurve=15).
struct TrackUniform {
    name: String,
    keys: Vec<Key>,
    value: f32,
}

impl TrackUniform {
    fn new(name: &str, keys: Vec<Key>) -> Self {
        Self {
            name: name.to_owned(),
            keys,
            value: 0.0,
        }
    }
}

impl Uniform for TrackUniform {
    fn uniform_pair(&self) -> (String, UniformType) {
        (self.name.clone(), UniformType::Float1)
    }

    fn set_time(&mut self, t: f64) {
        self.value = eval_track(&self.keys, t) as f32;
    }

    fn apply(&self, material: &Material) {
        material.set_uniform(&self.name, self.value);
    }
}

/// Track uniform that also publishes its value to the multi-pass bloom runtime.
struct SharedTrackUniform {
    name: String,
    keys: Vec<Key>,
    shared: Arc<AtomicU32>,
    value: f32,
}

impl Uniform for SharedTrackUniform {
    fn uniform_pair(&self) -> (String, UniformType) {
        (self.name.clone(), UniformType::Float1)
    }

    fn set_time(&mut self, t: f64) {
        self.value = eval_track(&self.keys, t) as f32;
        self.shared.store(self.value.to_bits(), Ordering::Relaxed);
    }

    fn apply(&self, material: &Material) {
        material.set_uniform(&self.name, self.value);
    }
}

/// Constant that switches from `before` to `after` at `freeze(t)` with a step.
struct StepUniform {
    name: String,
    before: f32,
    after: f32,
    freeze: f64,
    value: f32,
}

impl Uniform for StepUniform {
    fn uniform_pair(&self) -> (String, UniformType) {
        (self.name.clone(), UniformType::Float1)
    }

    fn set_time(&mut self, t: f64) {
        self.value = if t < self.freeze { self.before } else { self.after };
    }

    fn apply(&self, material: &Material) {
        material.set_uniform(&self.name, self.value);
    }
}

/// One DimensionSlash geometry scalar: holds the last slash key at or before t.
struct SlashUniform {
    name: String,
    keys: Vec<SlashKey>,
    field: u8,
    value: f32,
}

impl Uniform for SlashUniform {
    fn uniform_pair(&self) -> (String, UniformType) {
        (self.name.clone(), UniformType::Float1)
    }

    fn set_time(&mut self, t: f64) {
        if self.keys.is_empty() {
            self.value = 0.0;
            return;
        }
        let mut current = &self.keys[0];
        for key in &self.keys {
            if key.t <= t {
                current = key;
            } else {
                break;
            }
        }
        self.value = match self.field {
            0 => current.x,
            1 => current.y,
            2 => current.ld,
            _ => current.sd,
        } as f32;
    }

    fn apply(&self, material: &Material) {
        material.set_uniform(&self.name, self.value);
    }
}

/// Ametrine vignette darkness driven by `AmetrineState`.
struct AmetrineVignetteUniform {
    state: AmetrineState,
    value: f32,
}

impl Uniform for AmetrineVignetteUniform {
    fn uniform_pair(&self) -> (String, UniformType) {
        ("vignetteDarkness".to_owned(), UniformType::Float1)
    }

    fn set_time(&mut self, t: f64) {
        self.value = self.state.tick(t);
    }

    fn apply(&self, material: &Material) {
        material.set_uniform("vignetteDarkness", self.value);
    }
}

// ---------------------------------------------------------------------------
// Pass builders
// ---------------------------------------------------------------------------

fn f32_u(name: &str, value: f32) -> Box<dyn Uniform> {
    Box::new((name.to_owned(), value))
}

fn vec2_u(name: &str, x: f32, y: f32) -> Box<dyn Uniform> {
    Box::new((name.to_owned(), vec2(x, y)))
}

fn vec3_u(name: &str, x: f32, y: f32, z: f32) -> Box<dyn Uniform> {
    Box::new((name.to_owned(), vec3(x, y, z)))
}

fn track_map(data: &Value) -> Option<&serde_json::Map<String, Value>> {
    data.get("tracks").and_then(|v| v.as_object())
}

fn track_keys(data: &Value, name: &str) -> Option<Vec<Key>> {
    let keys = track_map(data).and_then(|m| m.get(name)).map(parse_keys)?;
    (!keys.is_empty()).then_some(keys)
}

fn add_track(
    tracks: Option<&serde_json::Map<String, Value>>,
    uniform: &str,
    track: &str,
    out: &mut Vec<Box<dyn Uniform>>,
) {
    if let Some(keys) = tracks.and_then(|m| m.get(track)).map(parse_keys) {
        if !keys.is_empty() {
            out.push(Box::new(TrackUniform::new(uniform, keys)));
        }
    }
}

fn setting_float(data: &Value, pass: &str, name: &str, fallback: f32) -> f32 {
    data.get("settings")
        .and_then(|s| s.get(pass))
        .and_then(|p| p.get("params"))
        .and_then(|p| p.get(name))
        .and_then(|v| v.as_f64())
        .map(|v| v as f32)
        .unwrap_or(fallback)
}

fn scalar_float(data: &Value, name: &str, fallback: f32) -> f32 {
    data.get("scalars")
        .and_then(|s| s.get(name))
        .and_then(|v| v.as_f64())
        .map(|v| v as f32)
        .unwrap_or(fallback)
}

fn make_effect(shader_key: &str, uniforms: Vec<Box<dyn Uniform>>) -> Option<Effect> {
    let source = Effect::get_official_preset(shader_key)?;
    let textures = super::official_fx::textures(shader_key);
    match Effect::new_with_textures(0.0..f64::INFINITY, source, uniforms, true, textures) {
        Ok(effect) => Some(effect),
        Err(err) => {
            tracing::warn!("official level-effect pass `{shader_key}` failed: {err:?}");
            None
        }
    }
}

fn push_pass(effects: &mut Vec<Effect>, shader_key: &str, uniforms: Vec<Box<dyn Uniform>>) {
    if let Some(effect) = make_effect(shader_key, uniforms) {
        effects.push(effect);
    }
}

fn glitch_uniforms(
    tracks: Option<&serde_json::Map<String, Value>>,
    l1: f32,
    l2: f32,
    l3: f32,
    s1: (f32, f32),
    s2: (f32, f32),
    s3: (f32, f32),
) -> Vec<Box<dyn Uniform>> {
    let mut u = Vec::new();
    add_track(tracks, "glitchRange", "glitchRange", &mut u);
    u.push(f32_u("rgbChannelOffset", 0.0));
    u.push(f32_u("layer1Speed", l1));
    u.push(f32_u("layer2Speed", l2));
    u.push(f32_u("layer3Speed", l3));
    u.push(vec2_u("layer1Strength", s1.0, s1.1));
    u.push(vec2_u("layer2Strength", s2.0, s2.1));
    u.push(vec2_u("layer3Strength", s3.0, s3.1));
    u
}

fn bloom_effect(
    tracks: Option<&serde_json::Map<String, Value>>,
    threshold: f32,
    radius: f32,
    intensity: f32,
    sample_rate: f32,
    iterations: i32,
    effects: &mut Vec<Effect>,
) {
    let shared = Arc::new(AtomicU32::new(0.0f32.to_bits()));
    let keys = tracks
        .and_then(|m| m.get("bloomBrightness"))
        .map(parse_keys)
        .unwrap_or_default();
    let uniforms: Vec<Box<dyn Uniform>> = vec![Box::new(SharedTrackUniform {
        name: "bloomBrightness".to_owned(),
        keys,
        shared: shared.clone(),
        value: 0.0,
    })];
    match Effect::new_official_bloom(
        uniforms,
        threshold,
        radius,
        intensity,
        sample_rate,
        iterations,
        shared,
    ) {
        Ok(effect) => effects.push(effect),
        Err(err) => tracing::warn!("official bloom pass failed: {err:?}"),
    }
}

fn build_hate(data: &Value) -> Vec<Effect> {
    let tracks = track_map(data);
    let mut effects = Vec::new();

    push_pass(
        &mut effects,
        "official_glitch",
        glitch_uniforms(tracks, 0.2, 0.1, 0.1, (1.0, 2.0), (0.5, 0.5), (1.0, 2.0)),
    );

    let mut u = Vec::new();
    add_track(tracks, "shiftRadius", "shiftRadius", &mut u);
    u.push(f32_u("screenDeform", 0.45));
    push_pass(&mut effects, "official_rgb_shift", u);

    let mut u = Vec::new();
    add_track(tracks, "vignetteRadius", "vignetteRadius", &mut u);
    add_track(tracks, "vignetteDarkness", "vignetteDarkness", &mut u);
    add_track(tracks, "vignetteNoiseBrightness", "vignetteNoiseBrightness", &mut u);
    add_track(tracks, "vignetteLineOpacity", "vignetteLineOpacity", &mut u);
    u.push(f32_u(
        "vignetteSmoothness",
        setting_float(data, "vignettePlus", "smoothness", 0.8),
    ));
    push_pass(&mut effects, "official_vignette_plus", u);

    let mut u = Vec::new();
    add_track(tracks, "convergence", "conv", &mut u);
    add_track(tracks, "edgeSmoothness", "edgeSmoothness", &mut u);
    u.push(f32_u("lensSize", 80.0));
    u.push(f32_u("lensAspect", 1.12));
    push_pass(&mut effects, "official_lens_distortion", u);

    let mut u = Vec::new();
    add_track(tracks, "brightness", "exposure", &mut u);
    add_track(tracks, "saturation", "saturate", &mut u);
    add_track(tracks, "contrast", "contrast", &mut u);
    u.push(vec3_u("averageColor", 0.5, 0.5, 0.5));
    push_pass(&mut effects, "official_esc", u);

    effects
}

fn build_desultory(data: &Value) -> Vec<Effect> {
    let tracks = track_map(data);
    let mut effects = Vec::new();

    let mut u = Vec::new();
    add_track(tracks, "shiftRadius", "shiftRadius", &mut u);
    u.push(f32_u("screenDeform", 0.45));
    push_pass(&mut effects, "official_rgb_shift", u);

    push_pass(
        &mut effects,
        "official_glitch",
        glitch_uniforms(tracks, 0.2, 0.1, 0.1, (1.0, 2.0), (0.5, 0.5), (1.0, 2.0)),
    );

    let mut u = Vec::new();
    add_track(tracks, "glitchDogScale", "glitchDogScale", &mut u);
    add_track(tracks, "glitchMapBrightness", "glitchMapBrightness", &mut u);
    add_track(tracks, "glitchMapContrast", "glitchMapContrast", &mut u);
    let freeze = scalar_float(data, "freezeTime", f32::MAX) as f64;
    u.push(f32_u("noiseFrameCount", 11.0));
    u.push(Box::new(StepUniform {
        name: "noiseMoveSpeed".to_owned(),
        before: 2.0,
        after: 0.0,
        freeze,
        value: 2.0,
    }));
    u.push(Box::new(StepUniform {
        name: "noiseEvolveSpeed".to_owned(),
        before: 2.0,
        after: 0.0,
        freeze,
        value: 2.0,
    }));
    u.push(vec2_u("noiseScale", 0.3, 0.36));
    u.push(vec2_u("noiseOffset", 0.0, 0.0));
    u.push(f32_u("seamBlend", 0.02));
    u.push(f32_u("displaceStrength", 0.2));
    u.push(vec2_u("displaceMapOffset", 0.11, 0.0));
    u.push(vec2_u("displaceMapScale", 1.0, 1.0));
    u.push(Box::new(StepUniform {
        name: "displaceSpeed".to_owned(),
        before: 1.0,
        after: 0.0,
        freeze,
        value: 1.0,
    }));
    u.push(vec2_u("glitchMapOffset", 0.0, 0.0));
    u.push(vec2_u("glitchMapScale", 5.6, 1.0));
    u.push(f32_u("centerMaskRadius", 0.094));
    u.push(f32_u("centerMaskSmoothness", 0.07));
    u.push(f32_u("edgeMaskRadius", 0.12));
    u.push(f32_u("edgeMaskSmoothness", 0.41));
    u.push(vec3_u("centerColor", 0.0, 0.2896262, 0.6037736));
    u.push(vec3_u("edgeColor", 0.06194376, 0.08723756, 0.1509434));
    u.push(f32_u("colorBlend", 0.776));
    push_pass(&mut effects, "official_glitch_dog", u);

    let mut u = Vec::new();
    add_track(tracks, "convergence", "convergence", &mut u);
    u.push(f32_u("lensSize", 50.0));
    u.push(f32_u("edgeSmoothness", 0.0));
    u.push(f32_u("lensAspect", 1.6));
    push_pass(&mut effects, "official_lens_distortion", u);

    bloom_effect(tracks, 0.308, 1.1, 1.85, 0.45, 3, &mut effects);

    // DimensionSlash: constants + five slash geometry tracks.
    let mut u = Vec::new();
    u.push(f32_u("SlashLightStrength", 30.0));
    u.push(f32_u("SlashLightFalloff", 35.0));
    u.push(f32_u("slashCount", 5.0));
    u.push(vec3_u("slashLightColor", 0.759434, 0.93157786, 1.0));
    if let Some(slashes) = data.get("slashes").and_then(|v| v.as_object()) {
        for index in 1..=5 {
            let key = format!("slash{index}Info");
            if let Some(keys) = slashes.get(&key).map(parse_slash_keys) {
                if keys.is_empty() {
                    continue;
                }
                for (field, suffix) in [(0u8, "PosX"), (1, "PosY"), (2, "LineDir"), (3, "SlashDir")] {
                    let name = format!("slash{index}{suffix}");
                    u.push(Box::new(SlashUniform {
                        name,
                        keys: keys.clone(),
                        field,
                        value: 0.0,
                    }));
                }
            }
            add_track(
                tracks,
                &format!("slash{index}Strength"),
                &format!("slash{index}Strength"),
                &mut u,
            );
        }
    }
    push_pass(&mut effects, "official_dimension_slash", u);

    let mut u = Vec::new();
    add_track(tracks, "vignetteRadius", "vignetteRadius", &mut u);
    add_track(tracks, "vignetteDarkness", "vignetteDarkness", &mut u);
    u.push(f32_u(
        "vignetteSmoothness",
        setting_float(data, "vignettePlus", "smoothness", 0.5),
    ));
    push_pass(&mut effects, "official_vignette_plus", u);

    effects
}

fn build_message(data: &Value) -> Vec<Effect> {
    let tracks = track_map(data);
    let mut effects = Vec::new();

    push_pass(
        &mut effects,
        "official_glitch",
        glitch_uniforms(tracks, 0.25, 1.7, 0.25, (0.31, 0.0), (1.28, 7.75), (0.06, -0.1)),
    );

    let mut u = Vec::new();
    add_track(tracks, "brightness", "exposure", &mut u);
    add_track(tracks, "saturation", "saturation", &mut u);
    add_track(tracks, "contrast", "contrast", &mut u);
    u.push(vec3_u("averageColor", 0.5, 0.5, 0.5));
    push_pass(&mut effects, "official_esc", u);

    let mut u = Vec::new();
    add_track(tracks, "bandWidth", "bandWidth", &mut u);
    add_track(tracks, "bandSmoothness", "bandSmoothness", &mut u);
    u.push(f32_u("bandBrightness", 1.0));
    u.push(f32_u("bandDir", 0.0));
    push_pass(&mut effects, "official_light_band", u);

    bloom_effect(tracks, 0.059, 0.6, 1.61, 0.35, 3, &mut effects);

    let mut u = Vec::new();
    add_track(tracks, "vignetteRadius", "vignetteRadius", &mut u);
    add_track(tracks, "vignetteDarkness", "vignetteDarkness", &mut u);
    add_track(tracks, "vignetteSmoothness", "vignetteSmoothness", &mut u);
    add_track(tracks, "vignetteNoiseBrightness", "vignetteNoiseBrightness", &mut u);
    add_track(tracks, "vignetteLineOpacity", "vignetteLineOpacity", &mut u);
    push_pass(&mut effects, "official_vignette_plus", u);

    let mut u = Vec::new();
    add_track(tracks, "convergence", "conv", &mut u);
    add_track(tracks, "edgeSmoothness", "edgeSmoothness", &mut u);
    u.push(f32_u("lensSize", 125.0));
    u.push(f32_u("lensAspect", 1.12));
    push_pass(&mut effects, "official_lens_distortion", u);

    effects
}

fn build_ametrine(data: &Value) -> (Vec<Effect>, AmetrineState) {
    let start = scalar_float(data, "eventStartTime", -1.0) as f64;
    let end = scalar_float(data, "eventEndTime", -1.0) as f64;
    let target = scalar_float(data, "targetVignetteDarkness", 0.0);
    let state = AmetrineState::new(start, end, target);
    let mut u: Vec<Box<dyn Uniform>> = Vec::new();
    u.push(Box::new(AmetrineVignetteUniform {
        state: state.clone(),
        value: 0.0,
    }));
    u.push(f32_u("vignetteRadius", 0.24));
    u.push(f32_u("vignetteSmoothness", 0.55));
    u.push(f32_u("vignetteLineOpacity", 0.0));
    let mut effects = Vec::new();
    push_pass(&mut effects, "official_simple_vignette", u);
    (effects, state)
}
