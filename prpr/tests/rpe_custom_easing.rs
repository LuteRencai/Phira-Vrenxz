//! RPE / RPE-Next 的 customEasing 曲线回归测试。
use prpr::core::{CustomEasing, PreparedCurve};
use prpr::fs::FileSystem;
use serde_json::json;

fn prepared(v: serde_json::Value) -> PreparedCurve {
    let easing: CustomEasing = serde_json::from_value(v).unwrap();
    easing.prepare().expect("prepare")
}

#[test]
fn curve_endpoints_and_hold() {
    // 两端 0 / 1，中间过冲 2，节点是 hold（阶跃）
    let c = prepared(json!({
        "curve": {
            "version": 1,
            "nodes": [
                {"x": 0.0, "y": 0.0, "mode": "hold"},
                {"x": 0.5, "y": 2.0, "mode": "hold"},
                {"x": 1.0, "y": 1.0}
            ]
        },
        "domain": [0.0, 0.98828125]
    }));
    assert_eq!(c.eval(0.0), 0.0);
    assert_eq!(c.eval(0.1), 0.0, "hold 段保持左节点");
    assert_eq!(c.eval(0.6), 2.0);
    assert_eq!(c.eval(1.0), 1.0);
    assert_eq!(c.eval(1.5), 1.0, "超出范围按端点");
    assert_eq!(c.eval(-1.0), 0.0);
}

#[test]
fn curve_linear_segments_and_normalization() {
    // 没有 hold：线性插值；首尾不是 0/1 时按首尾差值归一化
    let c = prepared(json!({
        "curve": {
            "nodes": [
                {"x": 0.0, "y": 10.0},
                {"x": 0.5, "y": 15.0},
                {"x": 1.0, "y": 20.0}
            ]
        }
    }));
    assert!((c.eval(0.25) - 0.25).abs() < 1e-6, "10..15 区间 1/4 处应到 0.25");
    assert!((c.eval(0.5) - 0.5).abs() < 1e-6);
    assert!((c.eval(0.75) - 0.75).abs() < 1e-6);
    assert_eq!(c.eval(0.0), 0.0);
    assert_eq!(c.eval(1.0), 1.0);
}

#[test]
fn curve_degenerate_falls_back() {
    let c: CustomEasing = serde_json::from_value(json!({
        "curve": {"version": 1, "nodes": [{"x": 0.0, "y": 1.0}, {"x": 1.0, "y": 1.0}]}
    }))
    .unwrap();
    assert!(c.prepare().is_none(), "全平曲线应退回内置缓动");
    let empty: CustomEasing = serde_json::from_value(json!({})).unwrap();
    assert!(empty.prepare().is_none());
}

#[test]
fn judge_line_uses_curve() {
    use std::io::{Cursor, Write};

    let chart_json = r#"{
      "META": {"offset": 0, "RPEVersion": 250},
      "BPMList": [{"bpm": 120, "startTime": [0,0,1]}],
      "judgeLineGroup": ["Default"],
      "judgeLineList": [{
        "Texture": "line.png",
        "isCover": 1,
        "eventLayers": [{
          "moveXEvents": [{
            "startTime": [0,0,1], "endTime": [1,0,1], "start": 0, "end": 100,
            "customEasing": {"curve": {"version": 1, "nodes": [
              {"x": 0.0, "y": 0.0, "mode": "hold"},
              {"x": 0.5, "y": 2.0, "mode": "hold"},
              {"x": 1.0, "y": 1.0}
            ]}}
          }]
        }],
        "notes": [],
        "numOfNotes": 0
      }]
    }"#;

    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    writer.start_file("chart.json", zip::write::SimpleFileOptions::default()).unwrap();
    writer.write_all(chart_json.as_bytes()).unwrap();
    let bytes = writer.finish().unwrap().into_inner();

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let mut fs = prpr::fs::ZipFileSystem::new(bytes).unwrap();
        let mut chart = prpr::parse::parse_rpe(chart_json, &mut fs, prpr::core::ChartExtra::default(), false)
            .await
            .expect("parse");
        let line = &mut chart.lines[0];
        let mut sample = |t: f64| {
            line.object.set_time(t);
            line.object.translation.0.now()
        };
        // 120 BPM => 1 拍 = 0.5s；事件跨 0..0.5s
        let (x0, x10, x25, x40, x50) = (sample(0.0), sample(0.1), sample(0.25), sample(0.4), sample(0.5));
        assert!((x10 - x0).abs() < 1e-6, "hold 段前 1/5 应保持 0");
        assert!((x40 - x25).abs() < 1e-6, "第二个 hold 段应保持不变");
        assert!(x50.abs() > 0. && (x25 / x50 - 2.).abs() < 1e-3, "曲线过冲 2 倍应体现在结果里");
    });
}
