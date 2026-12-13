
prpr_l10n::tl_file!("parser" ptl);

mod extra;
pub use extra::parse_extra;

mod pec;
pub use pec::parse_pec;

mod pgr;
pub use pgr::parse_phigros;

mod rpe;
pub use rpe::{lint, parse_rpe, parse_rpe_with, RPE_HEIGHT, RPE_WIDTH};

mod rpe_snake;

pub mod lyrics;

/// 有些编辑器会把 RPE 谱面导成 snake_case 的 `bpm_list` / `lines_list` 结构，
/// 这里统一归一化成标准 RPE JSON，后续判定/渲染/分析全部复用同一套解析。
pub fn normalize_chart_bytes(bytes: Vec<u8>) -> Vec<u8> {
    if !rpe_snake::looks_like(&bytes) {
        return bytes;
    }
    match rpe_snake::to_rpe(&bytes) {
        Ok(converted) => converted,
        // 转换失败就保持原样，后面照旧报它自己的错。
        Err(_) => bytes,
    }
}

#[derive(Debug, Default)]
pub struct ParseWarnings {
    pub has_new_speed_events: bool,
    pub has_attach_ui: bool,
}

pub(crate) fn process_lines(v: &mut [crate::core::JudgeLine]) {
    use crate::ext::NotNanExt;
    let mut times = Vec::new();

    let sorts = v
        .iter()
        .map(|line| {
            let mut idx: Vec<usize> = (0..line.notes.len()).collect();
            idx.sort_by_key(|id| line.notes[*id].time.not_nan());
            idx
        })
        .collect::<Vec<_>>();
    for (line, idx) in v.iter_mut().zip(sorts.iter()) {
        let v = &mut line.notes;
        let mut i = 0;
        while i < v.len() {
            times.push(v[idx[i]].time.not_nan());
            let mut j = i + 1;
            while j < v.len() && v[idx[j]].time == v[idx[i]].time {
                j += 1;
            }
            if j != i + 1 {
                times.push(v[idx[i]].time.not_nan());
            }
            i = j;
        }
    }
    times.sort();
    let mut mt = Vec::new();
    if !times.is_empty() {
        for i in 0..(times.len() - 1) {

            if times[i] == times[i + 1] && (i == 0 || times[i - 1] != times[i]) {
                mt.push(*times[i]);
            }
        }
    }
    for (line, idx) in v.iter_mut().zip(sorts.iter()) {
        let mut i = 0;
        for id in idx {
            let note = &mut line.notes[*id];
            let time = note.time;
            while i < mt.len() && mt[i] < time {
                i += 1;
            }
            if i < mt.len() && mt[i] == time {
                note.multiple_hint = true;
            }
        }
    }
}

#[rustfmt::skip]
pub const RPE_TWEEN_MAP: [crate::core::TweenId; 30] = {
    use crate::core::{easing_from as e, TweenMajor::*, TweenMinor::*};
    [
        2, 2,
        e(Sine, Out), e(Sine, In),
        e(Quad, Out), e(Quad, In),
        e(Sine, InOut), e(Quad, InOut),
        e(Cubic, Out), e(Cubic, In),
        e(Quart, Out), e(Quart, In),
        e(Cubic, InOut), e(Quart, InOut),
        e(Quint, Out), e(Quint, In),
        e(Expo, Out), e(Expo, In),
        e(Circ, Out), e(Circ, In),
        e(Back, Out), e(Back, In),
        e(Circ, InOut), e(Back, InOut),
        e(Elastic, Out), e(Elastic, In),
        e(Bounce, Out), e(Bounce, In),
        e(Bounce, InOut), e(Elastic, InOut),
    ]
};
