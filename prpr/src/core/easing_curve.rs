//! RPE / RPE-Next（RPE 2.5+，rpen）的 `customEasing` 自定义缓动曲线。
//!
//! 谱面里的事件可以不用 `easingType` 那套内置缓动，而是直接给一条手绘曲线：
//!
//! ```json
//! "customEasing": {
//!   "curve": { "version": 1, "nodes": [ { "x": 0, "y": 0, "mode": "hold" }, … ] },
//!   "domain": [0, 0.98828125]
//! }
//! ```
//!
//! - `nodes[].x` 是事件内的归一化进度（0 = 事件开始，1 = 事件结束），`nodes[].y`
//!   是对应的缓动输出；首尾通常是 0 / 1，中间允许任意过冲（这个格式就是这么用的）。
//! - `mode` 为 `"hold"` 时该段保持左节点的数值（阶跃），缺省或其它取值按线性插值。
//! - `domain` 只是 RPE 编辑器保存时记录的可视范围，播放时忽略。
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
pub struct CurveNode {
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub mode: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct EasingCurve {
    #[serde(default)]
    pub version: i64,
    #[serde(default)]
    pub nodes: Vec<CurveNode>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct CustomEasing {
    #[serde(default)]
    pub curve: Option<EasingCurve>,
    /// 编辑器视口，播放时忽略。
    #[serde(default)]
    pub domain: Option<[f64; 2]>,
}

impl CustomEasing {
    /// 整理成可求值的形式；曲线不可用（节点不足、退化）时返回 `None`，调用方退回内置缓动。
    pub fn prepare(&self) -> Option<PreparedCurve> {
        PreparedCurve::new(self.curve.as_ref()?)
    }
}

/// 整理后的曲线：`xs` 严格递增，输出按首尾差值归一化，
/// 保证 `eval(0.) == 0.`、`eval(1.) == 1.`，中间节点的过冲原样保留。
#[derive(Clone, Debug)]
pub struct PreparedCurve {
    xs: Vec<f64>,
    ys: Vec<f64>,
    hold: Vec<bool>,
    base: f64,
    scale: f64,
}

impl PreparedCurve {
    pub fn new(curve: &EasingCurve) -> Option<Self> {
        let mut nodes: Vec<(f64, f64, bool)> = curve
            .nodes
            .iter()
            .filter(|it| it.x.is_finite() && it.y.is_finite())
            .map(|it| (it.x, it.y, it.mode.as_deref() == Some("hold")))
            .collect();
        if nodes.len() < 2 {
            return None;
        }
        nodes.sort_by(|a, b| a.0.total_cmp(&b.0));
        // 同一个 x 上只留最后写入的节点，保证 xs 严格递增。
        nodes.dedup_by(|later, kept| {
            if later.0 == kept.0 {
                *kept = *later;
                true
            } else {
                false
            }
        });
        if nodes.len() < 2 {
            return None;
        }
        let base = nodes[0].1;
        let range = nodes[nodes.len() - 1].1 - base;
        if range.abs() < 1e-9 {
            return None;
        }
        let (mut xs, mut ys, mut hold) = (Vec::with_capacity(nodes.len()), Vec::with_capacity(nodes.len()), Vec::with_capacity(nodes.len()));
        for (x, y, h) in nodes {
            xs.push(x);
            ys.push(y);
            hold.push(h);
        }
        Some(Self {
            xs,
            ys,
            hold,
            base,
            scale: 1. / range,
        })
    }

    /// `p` 是事件内的归一化进度，返回归一化后的缓动输出（可过冲）。
    pub fn eval(&self, p: f64) -> f64 {
        if !p.is_finite() {
            return 0.;
        }
        let p = p.clamp(0., 1.);
        let i = self.xs.partition_point(|x| *x <= p);
        let value = if i == 0 {
            self.ys[0]
        } else if i >= self.xs.len() {
            self.ys[self.ys.len() - 1]
        } else {
            let j = i - 1;
            if self.hold[j] {
                self.ys[j]
            } else {
                let span = self.xs[i] - self.xs[j];
                if span <= 1e-9 {
                    self.ys[i]
                } else {
                    let k = (p - self.xs[j]) / span;
                    self.ys[j] + k * (self.ys[i] - self.ys[j])
                }
            }
        };
        (value - self.base) * self.scale
    }
}
