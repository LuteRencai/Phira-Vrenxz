//! Phigros 数据源联网冒烟测试：验证曲目表拉取 / 数字 id 反查 / 一首完整下载与 info.yml 解析。
//! 运行：cargo run -p Phira-Vrenxz --example pgr_smoke

use phira_vrenxz::phigros;

fn main() -> anyhow::Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        let songs = phigros::fetch_songs(true).await?;
        println!("songs = {}", songs.len());
        let sample = songs.iter().find(|s| s.diffs[2].is_some()).unwrap();
        let nid = phigros::num_id(&sample.id, 2);
        let key = phigros::lookup(nid).expect("lookup registered chart");
        println!(
            "lookup: nid={} id={} name={} diff={} level={} charter={}",
            nid,
            key.id,
            key.name,
            key.diff_name(),
            key.level(),
            key.charter
        );

        // 含中文/特殊字符的曲目 id 也验证 URL 编码
        if let Some(cn) = songs.iter().find(|s| s.id.chars().any(|c| !c.is_ascii())) {
            let cnid = phigros::num_id(&cn.id, 0);
            println!("cn sample: id={:?} nid={}", cn.id, cnid);
            if let Some(k) = phigros::lookup(cnid) {
                println!("  -> name={} diff={}", k.name, k.diff_name());
            }
        }

        // 下载一首完整谱面
        let first = songs.iter().find(|s| s.diffs[0].is_some()).unwrap();
        let nid = phigros::num_id(&first.id, 0);
        let dir = std::env::temp_dir().join("phira_pgr_smoke");
        let _ = std::fs::remove_dir_all(&dir);
        let key = phigros::download_chart(nid, &dir).await?;
        println!("downloaded: {} {} -> {:?}", key.name, key.diff_name(), dir);
        for f in ["chart.json", "music.ogg", "background.png", "info.yml"] {
            let meta = std::fs::metadata(dir.join(f)).expect(f);
            println!("  {f}: {} bytes", meta.len());
            assert!(meta.len() > 100, "{f} too small");
        }
        let info: prpr::info::ChartInfo = serde_yaml::from_reader(std::fs::File::open(dir.join("info.yml"))?)?;
        println!(
            "  info.yml: name={} level={} difficulty={} format={:?} chart={:?} music={:?} illu={:?}",
            info.name, info.level, info.difficulty, info.format, info.chart, info.music, info.illustration
        );

        // 验证谱面 JSON 能被 prpr 的 Pgr 解析器吃下
        let raw = std::fs::read(dir.join("chart.json"))?;
        match prpr::parse::parse_phigros(&String::from_utf8_lossy(&raw), Default::default(), false) {
            Ok(chart) => println!("parsed chart: lines={}", chart.lines.len()),
            Err(err) => println!("parse_phigros err: {err:?}"),
        }
        Ok(())
    })
}