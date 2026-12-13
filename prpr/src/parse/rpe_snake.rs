//! 兼容层：部分编辑器会把 RPE 家族的谱面导成 snake_case 的
//! `bpm_list` / `lines_list` / `version` 结构（音符与事件字段也是
//! `start_time`、`position_x`、`easing_mode` 这类写法）。
//!
//! 这类谱面和 RPE 完全同源，只差字段命名，所以这里只做一次字段归一化，
//! 生成标准 RPE JSON 后交给 `parse_rpe_with`，判定、渲染、分析全部复用现有实现。

use anyhow::{Context, Result};
use serde_json::{json, Map, Value};

/// 廉价探测：只要出现 `"lines_list"` 键就当成这种导出格式。
pub fn looks_like(bytes: &[u8]) -> bool {
    const NEEDLE: &[u8] = b"\"lines_list\"";
    bytes.windows(NEEDLE.len()).any(|w| w == NEEDLE)
}

pub fn to_rpe(bytes: &[u8]) -> Result<Vec<u8>> {
    let text = String::from_utf8_lossy(bytes);
    let src: Value = serde_json::from_str(&text).context("invalid snake rpe json")?;
    let chart = convert(&src)?;
    serde_json::to_vec(&chart).context("snake rpe serialize failed")
}

fn convert(src: &Value) -> Result<Value> {
    let mut bpms: Vec<(f64, Value)> = Vec::new();
    for item in src["bpm_list"].as_array().into_iter().flatten() {
        let Value::Array(parts) = item else {
            continue;
        };
        let time = parts.first().cloned().unwrap_or(Value::Null);
        let bpm = number(parts.get(1).unwrap_or(&Value::Null), 120.);
        bpms.push((beats(&time), json!({ "startTime": triple(&time), "bpm": bpm })));
    }
    if bpms.is_empty() {
        bpms.push((0., json!({ "startTime": [0, 0, 1], "bpm": 120.0 })));
    }
    bpms.sort_by(|a, b| a.0.total_cmp(&b.0));

    let lines: Vec<Value> = src["lines_list"]
        .as_array()
        .into_iter()
        .flatten()
        .map(convert_line)
        .collect();

    Ok(json!({
        "META": { "offset": 0, "RPEVersion": 200 },
        "BPMList": bpms.into_iter().map(|it| it.1).collect::<Vec<_>>(),
        "judgeLineList": lines,
    }))
}

fn convert_line(line: &Value) -> Value {
    let mut obj = Map::new();
    obj.insert("Name".into(), Value::String(text(&line["name"])));
    let texture = text(&line["texture"]);
    let texture = if texture.trim().is_empty() { "line.png".to_string() } else { texture };
    obj.insert("Texture".into(), Value::String(texture));
    if let Some(parent) = line["parent"].as_i64() {
        if parent >= 0 {
            obj.insert("father".into(), json!(parent));
        }
    }
    obj.insert("isCover".into(), json!(flag(&line["cover"]) as i32));
    obj.insert("zOrder".into(), json!(line["order"].as_i64().unwrap_or(0)));
    obj.insert("bpmfactor".into(), json!(1.0));

    let layers: Vec<Value> = line["events"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|layer| Value::Object(convert_layer(layer)))
        .collect();
    obj.insert("eventLayers".into(), Value::Array(layers));

    let notes: Vec<Value> = line["notes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(convert_note)
        .collect();
    if !notes.is_empty() {
        obj.insert("notes".into(), Value::Array(notes));
    }
    Value::Object(obj)
}

fn convert_layer(layer: &Value) -> Map<String, Value> {
    const CHANNELS: [(&str, &str); 5] = [
        ("alpha", "alphaEvents"),
        ("position_x", "moveXEvents"),
        ("position_y", "moveYEvents"),
        ("rotate", "rotateEvents"),
        ("speed", "speedEvents"),
    ];
    let mut obj = Map::new();
    for (src, dst) in CHANNELS {
        let Some(events) = layer[src].as_array() else {
            continue;
        };
        if events.is_empty() {
            continue;
        }
        obj.insert(dst.into(), Value::Array(events.iter().map(convert_event).collect()));
    }
    obj
}

fn convert_event(e: &Value) -> Value {
    // 该导出里缓动写成 (easing_mode, easing_value)：easing_value 直接就是 RPE 的
    // easingType（线性 = 1），easing_mode 目前只见过 0。value 缺失时退回线性。
    let mut easing = number(&e["easing_value"], 1.).round() as i32;
    if easing < 1 {
        easing = number(&e["easing_mode"], 0.).round() as i32 + 1;
    }
    json!({
        "startTime": triple(&e["start_time"]),
        "endTime": triple(&e["end_time"]),
        "start": number(&e["start_value"], 0.),
        "end": number(&e["end_value"], 0.),
        "easingType": easing.clamp(1, 99),
        "bezier": 0,
        "bezierPoints": [0.0, 0.0, 1.0, 1.0],
        "easingLeft": 0.0,
        "easingRight": 1.0,
    })
}

fn convert_note(n: &Value) -> Value {
    // 音符 alpha 在 RPE 里是 0~255，这种导出写 0~1，两种都接受。
    let raw_alpha = number(&n["alpha"], 1.);
    let alpha = if raw_alpha <= 1.0001 {
        (raw_alpha * 255.).round()
    } else {
        raw_alpha.round()
    };
    json!({
        "type": n["type"].as_i64().unwrap_or(1).clamp(1, 4),
        "above": flag(&n["above"]) as i32,
        "startTime": triple(&n["start_time"]),
        "endTime": triple(&n["end_time"]),
        "positionX": number(&n["position_x"], 0.),
        "yOffset": number(&n["offset_y"], 0.),
        "alpha": alpha.clamp(0., 255.) as u16,
        "size": number(&n["size"], 1.),
        "speed": number(&n["speed"], 1.),
        "isFake": flag(&n["fake"]) as i32,
        "visibleTime": number(&n["visible_time"], 999999.),
    })
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        _ => v.to_string(),
    }
}

fn flag(v: &Value) -> bool {
    v.as_bool().unwrap_or_else(|| v.as_i64().unwrap_or(0) != 0)
}

fn number(v: &Value, fallback: f64) -> f64 {
    v.as_f64().filter(|it| it.is_finite()).unwrap_or(fallback)
}

/// 时间既可能是 beat 三元组 `[小节, 分子, 分母]`，也可能是直接给的小节数。
fn triple(v: &Value) -> Value {
    match v {
        Value::Array(parts) => {
            let a = number(parts.first().unwrap_or(&Value::Null), 0.);
            let b = number(parts.get(1).unwrap_or(&Value::Null), 0.);
            let d = number(parts.get(2).unwrap_or(&Value::Null), 1.);
            if parts.len() >= 3 && d > 0. && a.fract() == 0. && b.fract() == 0. && d.fract() == 0. {
                return json!([a as i64, b as i64, d as i64]);
            }
            beat_json(a + if parts.len() >= 3 && d > 0. { b / d } else { b })
        }
        Value::Number(_) => beat_json(number(v, 0.)),
        _ => json!([0, 0, 1]),
    }
}

fn beats(v: &Value) -> f64 {
    match v {
        Value::Array(parts) => {
            let a = number(parts.first().unwrap_or(&Value::Null), 0.);
            let b = number(parts.get(1).unwrap_or(&Value::Null), 0.);
            let d = number(parts.get(2).unwrap_or(&Value::Null), 1.);
            a + if parts.len() >= 3 && d > 0. { b / d } else { b }
        }
        Value::Number(_) => number(v, 0.),
        _ => 0.,
    }
}

/// 小数拍转成 `[整拍, 分子, 分母]`，分母用 1000 保证精度够用。
fn beat_json(b: f64) -> Value {
    let b = if b.is_finite() { b.max(0.) } else { 0. };
    let whole = b.floor();
    let mut num = ((b - whole) * 1000.).round() as i64;
    let mut den = 1000i64;
    while num > 0 && den > 1 && num % 10 == 0 && den % 10 == 0 {
        num /= 10;
        den /= 10;
    }
    if num == 0 {
        den = 1;
    }
    json!([whole as i64, num, den])
}


