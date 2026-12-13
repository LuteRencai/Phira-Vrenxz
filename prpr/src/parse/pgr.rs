use anyhow::{Context, Result};
use macroquad::color::WHITE;
use serde::Deserialize;
use std::{cell::RefCell, collections::HashMap};
use tracing::warn;

use super::{process_lines, L10N_LOCAL};
use crate::{
    core::{
        Anim, AnimFloat, AnimVector, BlockArea, BlockMoveEvent, BlockRotateEvent, BlockScaleEvent, BpmList, Chart, ChartExtra, ChartSettings, JudgeLine,
        JudgeLineCache, JudgeLineKind, Keyframe, Note, NoteKind, Object, Vector, HEIGHT_RATIO,
    },
    ext::NotNanExt,
    judge::{HitSound, JudgeStatus},
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PgrEvent {
    pub start_time: f64,
    pub end_time: f64,
    pub start: f32,
    pub end: f32,
    #[serde(default)]
    pub start2: f32,
    #[serde(default)]
    pub end2: f32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PgrSpeedEvent {
    pub start_time: f64,
    pub end_time: f64,
    pub value: f32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PgrNote {
    #[serde(rename = "type")]
    kind: u8,
    time: f64,
    position_x: f32,
    hold_time: f64,
    speed: f32,
    #[allow(unused)]
    floor_position: f32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PgrJudgeLine {
    bpm: f64,
    #[serde(rename = "judgeLineDisappearEvents")]
    alpha_events: Vec<PgrEvent>,
    #[serde(rename = "judgeLineRotateEvents")]
    rotate_events: Vec<PgrEvent>,
    #[serde(rename = "judgeLineMoveEvents")]
    move_events: Vec<PgrEvent>,
    speed_events: Vec<PgrSpeedEvent>,

    notes_above: Vec<PgrNote>,
    notes_below: Vec<PgrNote>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PgrVec2 {
    x: f32,
    y: f32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PgrBlockRotateEvent {
    anchor: PgrVec2,
    time: f64,
    #[serde(default)]
    ease_type: i32,
    #[serde(default)]
    rotation: f32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PgrBlockMoveEvent {
    end_position: PgrVec2,
    time: f64,
    #[serde(default)]
    ease_type_x: i32,
    #[serde(default)]
    ease_type_y: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PgrBlockScaleEvent {
    anchor: PgrVec2,
    time: f64,
    #[serde(default)]
    ease_type_x: i32,
    #[serde(default)]
    ease_type_y: i32,
    scale: PgrVec2,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PgrBlockArea {
    #[serde(default)]
    top_right_percentage: PgrVec2,
    #[serde(default)]
    bottom_left_percentage: PgrVec2,
    #[serde(default)]
    appear_time: f64,
    #[serde(default)]
    enable_time: f64,
    #[serde(default)]
    disable_time: f64,
    #[serde(default)]
    disappear_time: f64,
    #[serde(default)]
    is_subtract: bool,
    #[serde(default)]
    rotate_events: Vec<PgrBlockRotateEvent>,
    #[serde(default)]
    move_events: Vec<PgrBlockMoveEvent>,
    #[serde(default)]
    scale_events: Vec<PgrBlockScaleEvent>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PgrChart {
    format_version: u32,
    offset: f32,
    judge_line_list: Vec<PgrJudgeLine>,
    #[serde(default)]
    block_area_list: Vec<PgrBlockArea>,
    /// Pgr 谱面里不一定存在的扩展键（`effects` / `shaderEvents` / `illusion` 等）。
    #[serde(default, flatten)]
    extensions: HashMap<String, serde_json::Value>,
}

macro_rules! validate_events {
    ($pgr:expr) => {
        $pgr.retain(|it| {
            if it.start_time > it.end_time {
                warn!("invalid time range, ignoring");
                false
            } else {
                true
            }
        });
    };
}

fn parse_speed_events(r: f64, mut pgr: Vec<PgrSpeedEvent>, max_time: f64) -> Result<(AnimFloat, AnimFloat)> {
    validate_events!(pgr);

    if pgr[0].start_time != 0. {
        pgr[0].start_time = 0.
    }
    let mut kfs = Vec::new();
    let mut pos = 0.;
    kfs.extend(pgr[..pgr.len().saturating_sub(1)].iter().map(|it| {
        let from_pos = pos;
        pos += ((it.end_time - it.start_time) * r) as f32 * it.value;
        Keyframe::new(it.start_time * r, from_pos, 2)
    }));
    let last = pgr.last().unwrap();
    kfs.push(Keyframe::new(last.start_time * r, pos, 2));
    kfs.push(Keyframe::new(max_time, pos + (max_time - last.start_time * r) as f32 * last.value, 0));
    for kf in &mut kfs {
        kf.value /= HEIGHT_RATIO as f32;
    }
    Ok((AnimFloat::new(pgr.iter().map(|it| Keyframe::new(it.start_time * r, it.value, 0)).collect()), AnimFloat::new(kfs)))
}

fn parse_float_events(r: f64, mut pgr: Vec<PgrEvent>) -> Result<AnimFloat> {
    validate_events!(pgr);
    let mut kfs = Vec::<Keyframe<f32>>::new();
    for e in pgr {
        if !kfs.last().is_some_and(|it| it.value == e.start) {
            kfs.push(Keyframe::new((e.start_time * r).max(0.), e.start, 2));
        }
        kfs.push(Keyframe::new(e.end_time * r, e.end, 2));
    }
    kfs.pop();
    Ok(AnimFloat::new(kfs))
}

fn parse_move_events(r: f64, mut pgr: Vec<PgrEvent>) -> Result<AnimVector> {
    validate_events!(pgr);
    let mut kf1 = Vec::<Keyframe<f32>>::new();
    let mut kf2 = Vec::<Keyframe<f32>>::new();
    for e in pgr {
        let st = (e.start_time * r).max(0.);
        let en = e.end_time * r;
        if !kf1.last().is_some_and(|it| it.value == e.start) {
            kf1.push(Keyframe::new(st, e.start, 2));
        }
        if !kf2.last().is_some_and(|it| it.value == e.start2) {
            kf2.push(Keyframe::new(st, e.start2, 2));
        }
        kf1.push(Keyframe::new(en, e.end, 2));
        kf2.push(Keyframe::new(en, e.end2, 2));
    }
    kf1.pop();
    kf2.pop();
    for kf in &mut kf1 {
        kf.value = -1. + kf.value * 2.;
    }
    for kf in &mut kf2 {
        kf.value = -1. + kf.value * 2.;
    }
    Ok(AnimVector(AnimFloat::new(kf1), AnimFloat::new(kf2)))
}

fn parse_move_events_fv1(r: f64, mut pgr: Vec<PgrEvent>) -> Result<AnimVector> {
    validate_events!(pgr);
    let mut kf1 = Vec::<Keyframe<f32>>::new();
    let mut kf2 = Vec::<Keyframe<f32>>::new();
    for e in pgr {
        let st = (e.start_time * r).max(0.);
        let en = e.end_time * r;
        if !kf1.last().is_some_and(|it| it.value == e.start) {
            let start = (e.start - e.start % 1000.) / 1000.;
            kf1.push(Keyframe::new(st, start, 2));
        }
        if !kf2.last().is_some_and(|it| it.value == e.start2) {
            let start2 = e.start % 1000.;
            kf2.push(Keyframe::new(st, start2, 2));
        }
        let end = (e.end - e.end % 1000.) / 1000.;
        let end2 = e.end % 1000.;
        kf1.push(Keyframe::new(en, end, 2));
        kf2.push(Keyframe::new(en, end2, 2));
    }
    kf1.pop();
    kf2.pop();
    for kf in &mut kf1 {
        kf.value = (-880. + kf.value * 2.) / 880.;
    }
    for kf in &mut kf2 {
        kf.value = (-520. + kf.value * 2.) / 520.;
    }
    Ok(AnimVector(AnimFloat::new(kf1), AnimFloat::new(kf2)))
}

fn parse_notes(r: f64, mut pgr: Vec<PgrNote>, _speed: &mut AnimFloat, height: &mut AnimFloat, above: bool) -> Result<Vec<Note>> {

    if pgr.is_empty() {
        return Ok(Vec::new());
    }
    pgr.sort_by_key(|it| it.time.not_nan());
    pgr.into_iter()
        .map(|pgr| {
            let time = pgr.time * r;
            let kind = match pgr.kind {
                1 => NoteKind::Click,
                2 => NoteKind::Drag,
                3 => {
                    let end_time = (pgr.time + pgr.hold_time) * r;
                    height.set_time(end_time);
                    NoteKind::Hold {
                        end_time,
                        end_height: height.now() as f64,
                    }
                }
                4 => NoteKind::Flick,
                _ => ptl!(bail "unknown-note-type", "type" => pgr.kind),
            };
            let hitsound = HitSound::default_from_kind(&kind);
            Ok(Note {
                object: Object {
                    translation: AnimVector(AnimFloat::fixed(pgr.position_x * (2. * 9. / 160.)), AnimFloat::default()),
                    ..Default::default()
                },
                kind,
                hitsound,
                time,
                speed: if pgr.kind == 3 { 1. } else { pgr.speed as f64 },
                height: {
                    height.set_time(time);
                    height.now() as f64
                },

                above,
                multiple_hint: false,
                fake: false,
                judge: JudgeStatus::NotJudged,
                color: WHITE,
                fx_color: None,
                judge_area: 1.,
            protected: false,
            })
        })
        .collect()
}

fn parse_judge_line(pgr: PgrJudgeLine, max_time: f64, format_version: u32) -> Result<JudgeLine> {
    let r = 60. / 32. / pgr.bpm;
    let (mut speed, mut height) = parse_speed_events(r, pgr.speed_events, max_time).context("Failed to parse speed events")?;
    let notes_above = parse_notes(r, pgr.notes_above, &mut speed, &mut height, true).context("Failed to parse notes above")?;
    let mut notes_below = parse_notes(r, pgr.notes_below, &mut speed, &mut height, false).context("Failed to parse notes below")?;
    let mut notes = notes_above;
    notes.append(&mut notes_below);
    let cache = JudgeLineCache::new(&mut notes);
    Ok(JudgeLine {
        object: Object {
            alpha: parse_float_events(r, pgr.alpha_events).with_context(|| ptl!("alpha-events-parse-failed"))?,
            rotation: parse_float_events(r, pgr.rotate_events).with_context(|| ptl!("rotate-events-parse-failed"))?,
            translation: {
                match format_version {
                    1 => parse_move_events_fv1(r, pgr.move_events).with_context(|| ptl!("move-events-parse-failed"))?,
                    3 => parse_move_events(r, pgr.move_events).with_context(|| ptl!("move-events-parse-failed"))?,
                    _ => ptl!(bail "unknown-format-version"),
                }
            },
            ..Default::default()
        },
        ctrl_obj: RefCell::default(),
        kind: JudgeLineKind::Normal,
        height,
        incline: AnimFloat::default(),
        notes,
        color: Anim::default(),
        parent: None,
        rot_with_parent: false,
        z_index: 0,
        show_below: false,
        attach_ui: None,
        texture_anchor: (0.5, 0.5),

        cache,
    })
}

fn anim_from_kfs(mut kfs: Vec<Keyframe<f32>>, def: f32) -> AnimFloat {
    if kfs.is_empty() {
        AnimFloat::fixed(def)
    } else {
        kfs.sort_by(|a, b| a.time.total_cmp(&b.time));
        AnimFloat::new(kfs)
    }
}

/// 解析谱面 JSON 顶层 blockAreaList 为噪域运行时对象。
/// 事件时间轴单位：秒（与 appear/enable/disable/disappear 及 res.time 同一基准）。
pub(crate) fn parse_block_areas(list: Vec<PgrBlockArea>) -> Vec<BlockArea> {
    list.into_iter()
        .map(|b| BlockArea {
            top_right: Vector::new(b.top_right_percentage.x, b.top_right_percentage.y),
            bottom_left: Vector::new(b.bottom_left_percentage.x, b.bottom_left_percentage.y),
            appear_time: b.appear_time,
            enable_time: b.enable_time,
            disable_time: b.disable_time,
            disappear_time: b.disappear_time,
            is_subtract: b.is_subtract,
            active_intervals: Vec::new(),
            absolute_scale: false,
            base_px: Vector::zeros(),
            move_x_events: Vec::new(),
            move_y_events: Vec::new(),
            rotate_events: b
                .rotate_events
                .into_iter()
                .map(|e| BlockRotateEvent {
                    anchor: Vector::new(e.anchor.x, e.anchor.y),
                    time: e.time,
                    ease: e.ease_type,
                    rotation: e.rotation,
                })
                .collect(),
            move_events: b
                .move_events
                .into_iter()
                .map(|e| BlockMoveEvent {
                    end: Vector::new(e.end_position.x, e.end_position.y),
                    time: e.time,
                    ease_x: e.ease_type_x,
                    ease_y: e.ease_type_y,
                })
                .collect(),
            scale_events: b
                .scale_events
                .into_iter()
                .map(|e| BlockScaleEvent {
                    anchor: Vector::new(e.anchor.x, e.anchor.y),
                    time: e.time,
                    ease_x: e.ease_type_x,
                    ease_y: e.ease_type_y,
                    scale: Vector::new(e.scale.x, e.scale.y),
                })
                .collect(),
        })
        .collect()
}

/// Pgr 谱面里的时间：秒（浮点）或 RPE 三连音（按 `bpm` 换算成秒）。
fn pgr_effect_time(v: &serde_json::Value, bpm: f64) -> Option<f64> {
    if let Some(n) = v.as_f64() {
        return Some(n);
    }
    let a = v.as_array()?;
    if a.len() != 3 {
        return None;
    }
    let beats = a[0].as_f64()? + a[1].as_f64()? / a[2].as_f64()?;
    Some(beats * 60. / bpm)
}

/// Phigros 官方 easeType → 引擎 TweenId。
///
/// 官方枚举：0 Linear、1 InSine … 12 InOutQuart、13 Zero（保持起点）、
/// 14 One（立刻到终点）、15 AnimationCurve。引擎表：0 zero、1 one、2 linear、
/// 3 InSine … 14 InOutQuart，所以 0..12 整体右移一位。
fn pgr_ease_to_tween(ease: i64) -> u8 {
    if (0..=12).contains(&ease) {
        (ease + 2) as u8
    } else {
        2
    }
}

/// 解析 Pgr 谱面自带的异象后处理（`effects` / `shaderEvents`）。
///
/// 和 RPE 那条路不同：Pgr 没有 BPMList 可以换算，事件时间一律按**秒**读，
/// `vars` 每个值支持 标量 / vec2 / vec4 / 关键帧段数组（`[{startTime,endTime,start,end}, …]`）。
/// `build = false` 时不建 Effect（后台线程没有 GL 上下文）。
fn parse_pgr_effects(raw: &serde_json::Value, bpm: f64, build: bool) -> Vec<crate::core::Effect> {
    if !build {
        return Vec::new();
    }
    let mut events: Vec<&serde_json::Value> = Vec::new();
    for key in ["effects", "shaderEvents"] {
        events.extend(raw[key].as_array().into_iter().flatten());
    }
    let mut out = Vec::new();
    for e in events {
        let Some(name) = e
            .get("shader")
            .or_else(|| e.get("shaderType"))
            .or_else(|| e.get("name"))
            .and_then(|v| v.as_str())
        else {
            continue;
        };
        let base = name
            .replace('\\', "/")
            .rsplit('/')
            .next()
            .unwrap_or(name)
            .trim_end_matches(".glsl")
            .trim_end_matches(".frag")
            .trim_end_matches("_pr")
            .to_ascii_lowercase();
        // 优先级：RPE 预设 → Phigros 官方后处理（official_*） → 内置预设。
        let Some(source) = crate::core::Effect::get_rpe_preset(&format!("{base}_pr"))
            .or_else(|| crate::core::Effect::get_official_preset(&base))
            .or_else(|| crate::core::Effect::get_preset(&base))
        else {
            continue;
        };
        let is_official = crate::core::Effect::get_official_preset(&base).is_some();
        let start = e
            .get("startTime")
            .or_else(|| e.get("start"))
            .and_then(|v| pgr_effect_time(v, bpm))
            .unwrap_or(0.);
        let end = e
            .get("endTime")
            .or_else(|| e.get("end"))
            .and_then(|v| pgr_effect_time(v, bpm))
            .unwrap_or(start);
        if end <= start {
            continue;
        }
        let global = e
            .get("global")
            .and_then(|v| v.as_bool().or_else(|| v.as_i64().map(|n| n != 0)))
            .unwrap_or(true);
        let mut uniforms: Vec<Box<dyn crate::core::Uniform>> = Vec::new();
        if is_official {
            // Atlas geometry for the ES2 stand-in of the official sampler2DArray.
            if base == "official_glitch_dog" {
                let (tx, ty) = crate::core::official_fx::WIRE_NOISE_TEXEL_SIZE;
                uniforms.push(Box::new(("wireNoiseTexelSize".to_owned(), macroquad::prelude::vec2(tx, ty))));
                uniforms.push(Box::new(("wireNoiseFrames".to_owned(), crate::core::official_fx::WIRE_NOISE_FRAMES)));
            }
        }
        if let Some(vars) = e["vars"].as_object() {
            for (key, value) in vars {
                if ["time", "screenSize", "UVScale"].contains(&key.as_str()) {
                    continue;
                }
                if let Some(n) = value.as_f64() {
                    uniforms.push(Box::new((key.clone(), n as f32)));
                } else if let Some(a) = value.as_array() {
                    if a.first().is_some_and(|v| v.is_object()) {
                        let mut kfs: Vec<Keyframe<f32>> = Vec::new();
                        for item in a {
                            let Some(k_start) = item.get("startTime").and_then(|v| pgr_effect_time(v, bpm)) else {
                                continue;
                            };
                            let k_end = item
                                .get("endTime")
                                .and_then(|v| pgr_effect_time(v, bpm))
                                .unwrap_or(k_start);
                            let start_v = item.get("start").and_then(|v| v.as_f64()).unwrap_or(0.) as f32;
                            let end_v = item.get("end").and_then(|v| v.as_f64()).unwrap_or(start_v as f64) as f32;
                            // Phigros 官方 easeType：13 = 保持起点值，14 = 立刻跳到终点值，
                            // 15 = AnimationCurve（引擎收到的是已线性化的分段），其余是标准缓动。
                            let ease = item.get("ease").and_then(|v| v.as_i64()).unwrap_or(0);
                            let tween = match ease {
                                13 => 0, // zero：整段保持起点值
                                14 => 1, // one：整段保持终点值
                                _ => pgr_ease_to_tween(ease),
                            };
                            // 时间必须严格递增：相邻段共用端点时只保留一份。
                            if kfs.last().map_or(true, |kf| (kf.time - k_start).abs() > 1e-9) {
                                kfs.push(Keyframe::new(k_start, start_v, tween));
                            }
                            if k_end > k_start {
                                kfs.push(Keyframe::new(k_end, end_v, tween));
                            }
                        }
                        if !kfs.is_empty() {
                            uniforms.push(Box::new((key.clone(), Anim::new(kfs))));
                        }
                    } else if a.len() == 2 {
                        if let (Some(x), Some(y)) = (a[0].as_f64(), a[1].as_f64()) {
                            uniforms.push(Box::new((key.clone(), macroquad::prelude::vec2(x as f32, y as f32))));
                        }
                    } else if a.len() == 3 {
                        let values: Vec<f32> = a.iter().filter_map(|v| v.as_f64().map(|n| n as f32)).collect();
                        if values.len() == 3 {
                            uniforms.push(Box::new((
                                key.clone(),
                                macroquad::prelude::vec3(values[0], values[1], values[2]),
                            )));
                        }
                    } else if a.len() == 4 {
                        let values: Vec<f32> = a.iter().filter_map(|v| v.as_f64().map(|n| n as f32)).collect();
                        if values.len() == 4 {
                            uniforms.push(Box::new((
                                key.clone(),
                                macroquad::prelude::Color::new(values[0], values[1], values[2], values[3]),
                            )));
                        }
                    }
                } else if value.is_object() {
                    if let Some(n) = value.get("end").and_then(|v| v.as_f64()) {
                        uniforms.push(Box::new((key.clone(), n as f32)));
                    }
                }
            }
        }
        let textures = if is_official {
            crate::core::official_fx::textures(&base)
        } else {
            Vec::new()
        };
        match crate::core::Effect::new_with_textures(start..end, source, uniforms, global, textures)
        {
            Ok(effect) => out.push(effect),
            Err(err) => tracing::warn!("pgr effect `{base}` not built: {err:?}"),
        }
    }
    tracing::info!("pgr effects: {} built", out.len());
    out
}

pub fn parse_phigros(source: &str, extra: ChartExtra, build_effects: bool) -> Result<Chart> {
    let pgr: PgrChart = serde_json::from_str(source).with_context(|| ptl!("json-parse-failed"))?;
    let format_version = pgr.format_version;
    let max_time = *pgr
        .judge_line_list
        .iter()
        .map(|line| {
            (line
                .notes_above
                .iter()
                .chain(line.notes_below.iter())
                .map(|note| note.time.not_nan())
                .max()
                .unwrap_or_default()
                * (60. / line.bpm / 32.))
                .not_nan()
        })
        .max()
        .unwrap_or_default()
        + 1.;
    let mut lines = pgr
        .judge_line_list
        .into_iter()
        .enumerate()
        .map(|(id, pgr)| parse_judge_line(pgr, max_time, format_version).with_context(|| ptl!("judge-line-location", "jlid" => id)))
        .collect::<Result<Vec<_>>>()?;

    process_lines(&mut lines);
    let block_areas = parse_block_areas(pgr.block_area_list);
    let bpm = pgr
        .extensions
        .get("effectsBpm")
        .and_then(|v| v.as_f64())
        .unwrap_or(202.);
    let effects = parse_pgr_effects(
        &serde_json::Value::Object(pgr.extensions.into_iter().collect()),
        bpm,
        build_effects,
    );
    let mut chart = Chart::new(
        pgr.offset,
        lines,
        BpmList::default(),
        ChartSettings::default(),
        extra,
        HashMap::new(),
        block_areas,
    );
    chart.extra.effects.extend(effects);
    Ok(chart)
}
