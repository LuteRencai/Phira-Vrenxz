//! Phira 查分：走 Phira 官方 API，查某个玩家的 rks 与 Best 池。
//!
//! 链路：`/user/{id}`（或 `/user?search=名字`）拿昵称与 rks
//! → `/record/get-pool/{id}` 拿 `bestPool`（每条只有 record / chart / 单曲 rks）
//! → `/record/multi-get?ids=…` 补分数 / 准确率 / FC
//! → `/chart/multi-get?ids=…` 补曲名 / 难度 / 定数 / 曲绘
//! → 套用和 Phigros 查分完全一样的 `B30` 结构，页面与成绩图都不用重写。
//!
//! API 依据：<https://www.xuziyao.com/posts/9/>（非官方文档，2026-01 版）。

use crate::phiscore::{level_name, B30, Play};
use anyhow::{anyhow, bail, Result};
use serde_json::Value;
use std::{collections::HashMap, path::PathBuf, sync::{mpsc, Arc}};

/// 主站；备用镜像 `https://phira.5wyxi.com`，主站失败时自动切一次
const BASES: [&str; 2] = ["https://api.phira.cn", "https://phira.5wyxi.com"];

/// 去掉用户名两头的空白（粘贴常带）
pub fn clean_query(s: &str) -> String {
    s.trim().to_string()
}

fn ill_dir() -> Option<PathBuf> {
    crate::dir::root()
        .ok()
        .map(|r| PathBuf::from(r).join("phira_ill"))
}

/// 本地已经缓存下来的 Phira 曲绘（谱面 id 命名）
pub fn cached_ill(chart: i64) -> Option<Arc<image::RgbaImage>> {
    let dir = ill_dir()?;
    let bytes = std::fs::read(dir.join(format!("{chart}.png"))).ok()?;
    image::load_from_memory(&bytes)
        .ok()
        .map(|i| Arc::new(i.into_rgba8()))
}

pub fn spawn(query: String) -> mpsc::Receiver<Result<B30>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        // 和 phiscore 一样：裸线程里 reqwest 需要一个自己的 tokio reactor
        let rt = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => {
                let _ = tx.send(Err(anyhow!("初始化网络运行时失败：{e}")));
                return;
            }
        };
        let r = rt.block_on(query_async(&query));
        let _ = tx.send(r);
    });
    rx
}

pub async fn fetch(query: &str) -> Result<B30> {
    query_async(query).await
}

async fn get_json(client: &reqwest::Client, url: &str, what: &str) -> Result<Value> {
    let resp = client
        .get(url)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| anyhow!("{what}：网络错误 {e}"))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let msg = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| {
                v["error"]
                    .as_str()
                    .or_else(|| v["code"].as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| body.chars().take(120).collect());
        bail!("{what}失败（HTTP {}）：{msg}", status.as_u16());
    }
    serde_json::from_str(&body).map_err(|e| anyhow!("{what}：响应不是 JSON（{e}）"))
}

/// 主站不通时换镜像再来一次
async fn get_json_mirror(client: &reqwest::Client, path: &str, what: &str) -> Result<Value> {
    let mut last: Option<anyhow::Error> = None;
    for base in BASES {
        match get_json(client, &format!("{base}{path}"), what).await {
            Ok(v) => return Ok(v),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| anyhow!("{what}失败")))
}

fn json_ids(ids: &[i64]) -> String {
    ids.iter()
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// 分块拉 multi-get（一次最多 20 个，URL 别撑太长）
async fn multi_get(
    client: &reqwest::Client,
    kind: &str,
    ids: &[i64],
) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for chunk in ids.chunks(20) {
        if chunk.is_empty() {
            continue;
        }
        let path = format!("/{kind}/multi-get?ids={}", json_ids(chunk));
        let v = get_json_mirror(client, &path, "读取记录").await?;
        match v {
            Value::Array(a) => out.extend(a),
            _ => bail!("{kind}/multi-get 返回的不是数组"),
        }
    }
    Ok(out)
}

/// `/user/{id}`；纯数字按 ID 查，其它按用户名搜索（先找完全同名的，没有就取第一条）
async fn fetch_user(client: &reqwest::Client, query: &str) -> Result<(i64, String, f32)> {
    if let Ok(id) = query.trim().parse::<i64>() {
        let v = get_json_mirror(client, &format!("/user/{id}"), "查询用户").await?;
        let uid = v["id"].as_i64().unwrap_or(id);
        let name = v["name"].as_str().unwrap_or("Phira").to_string();
        let rks = v["rks"].as_f64().unwrap_or(0.) as f32;
        return Ok((uid, name, rks));
    }
    let path = format!("/user?search={}", crate::phiscore::encode_path(query));
    let v = get_json_mirror(client, &path, "搜索用户").await?;
    let list = v["results"]
        .as_array()
        .cloned()
        .or_else(|| v.as_array().cloned())
        .unwrap_or_default();
    let pick = list
        .iter()
        .find(|u| {
            u["name"]
                .as_str()
                .map(|n| n.eq_ignore_ascii_case(query.trim()))
                .unwrap_or(false)
        })
        .or_else(|| list.first())
        .ok_or_else(|| anyhow!("找不到用户「{query}」"))?;
    let uid = pick["id"].as_i64().ok_or_else(|| anyhow!("搜索结果里没有 id"))?;
    let name = pick["name"].as_str().unwrap_or("Phira").to_string();
    let rks = pick["rks"].as_f64().unwrap_or(0.) as f32;
    Ok((uid, name, rks))
}

/// `"IN Lv.13"` / `"AT Lv.15"` → 0=EZ 1=HD 2=IN 3=AT
fn level_of(s: &str) -> usize {
    let head = s.split([' ', '.']).next().unwrap_or("");
    match head.to_ascii_uppercase().as_str() {
        "EZ" => 0,
        "HD" => 1,
        "IN" => 2,
        _ => 3,
    }
}

async fn query_async(query: &str) -> Result<B30> {
    let query = clean_query(query);
    if query.is_empty() {
        bail!("先填 Phira 用户 ID 或用户名");
    }
    let client = reqwest::Client::builder()
        .user_agent("Phira-Vrenxz/1.3.31PRO")
        .timeout(std::time::Duration::from_secs(20))
        .build()?;

    let (uid, nickname, user_rks) = fetch_user(&client, &query).await?;

    let pool = get_json_mirror(&client, &format!("/record/get-pool/{uid}"), "读取 Best 池").await?;
    let srv_rks = pool["rks"].as_f64().unwrap_or(0.) as f32;
    let entries: Vec<(i64, i64, f32)> = pool["bestPool"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    Some((
                        e["chart"].as_i64()?,
                        e["record"].as_i64()?,
                        e["rks"].as_f64().unwrap_or(0.) as f32,
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    if entries.is_empty() {
        bail!("这个账号还没有计入 rks 的成绩（Best 池是空的）");
    }

    let rec_ids: Vec<i64> = entries.iter().map(|e| e.1).collect();
    let chart_ids: Vec<i64> = entries.iter().map(|e| e.0).collect();
    let records = multi_get(&client, "record", &rec_ids).await?;
    let charts = multi_get(&client, "chart", &chart_ids).await?;

    let rec_map: HashMap<i64, &Value> = records
        .iter()
        .filter_map(|v| v["id"].as_i64().map(|id| (id, v)))
        .collect();
    let chart_map: HashMap<i64, &Value> = charts
        .iter()
        .filter_map(|v| v["id"].as_i64().map(|id| (id, v)))
        .collect();

    let mut plays: Vec<Play> = Vec::new();
    let mut level_counts = [0usize; 4];
    let (mut clear, mut fc, mut phi) = (0usize, 0usize, 0usize);
    for (chart_id, rec_id, rks) in &entries {
        let rec = rec_map.get(rec_id).copied();
        let chart = chart_map.get(chart_id).copied();
        let score = rec.and_then(|r| r["score"].as_i64()).unwrap_or(0) as i32;
        let acc = rec.and_then(|r| r["accuracy"].as_f64()).unwrap_or(0.) as f32;
        let full_combo = rec
            .and_then(|r| r["full_combo"].as_bool())
            .unwrap_or(false);
        let level_str = chart
            .and_then(|c| c["level"].as_str())
            .unwrap_or("AT Lv.0");
        let level = level_of(level_str);
        let diff = chart
            .and_then(|c| c["difficulty"].as_f64())
            .unwrap_or(0.) as f32;
        let song = chart
            .and_then(|c| c["name"].as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("谱面 #{chart_id}"));
        level_counts[level.min(3)] += 1;
        if score >= 700_000 {
            clear += 1;
        }
        if full_combo {
            fc += 1;
        }
        if score >= 1_000_000 {
            phi += 1;
        }
        plays.push(Play {
            id: chart_id.to_string(),
            song,
            level,
            diff,
            score,
            acc,
            fc: full_combo,
            rating: *rks,
            ill: cached_ill(*chart_id),
        });
    }
    plays.sort_by(|a, b| b.rating.total_cmp(&a.rating));

    let total = plays.len();
    let rks = if srv_rks > 0.01 {
        srv_rks
    } else if user_rks > 0.01 {
        user_rks
    } else {
        let n = plays.len().max(1) as f32;
        (plays.iter().map(|p| p.rating * p.rating).sum::<f32>() / n).sqrt()
    };

    let mut b30 = B30 {
        nickname,
        rks,
        total,
        level_counts,
        clear,
        fc,
        phi,
        phira: true,
        plays,
    };
    attach_illustrations(&client, &mut b30, &charts).await;
    Ok(b30)
}

// ---------------------------------------------------------------- 曲绘

async fn load_ill(client: &reqwest::Client, chart: i64, url: &str) -> Option<Arc<image::RgbaImage>> {
    if url.is_empty() {
        return cached_ill(chart);
    }
    let dir = ill_dir()?;
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(format!("{chart}.png"));
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(_) => {
            let resp = client.get(url).send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let b = resp.bytes().await.ok()?.to_vec();
            let _ = std::fs::write(&path, &b);
            b
        }
    };
    let img = image::load_from_memory(&bytes).ok()?.into_rgba8();
    Some(Arc::new(img))
}

/// 给 Best 池补曲绘：先看本地缓存，没有就按 chart 里的 illustration URL 下
async fn attach_illustrations(client: &reqwest::Client, b30: &mut B30, charts: &[Value]) {
    use futures_util::StreamExt;
    let mut urls: HashMap<i64, String> = HashMap::new();
    for c in charts {
        if let (Some(id), Some(u)) = (c["id"].as_i64(), c["illustration"].as_str()) {
            urls.insert(id, u.to_string());
        }
    }
    let jobs: Vec<(i64, String)> = b30
        .plays
        .iter()
        .map(|p| {
            let id = p.id.parse::<i64>().unwrap_or(0);
            let url = urls.get(&id).cloned().unwrap_or_default();
            (id, url)
        })
        .collect();
    let found: Vec<(i64, Option<Arc<image::RgbaImage>>)> =
        futures_util::stream::iter(jobs.into_iter().map(|(id, url)| {
            let client = client.clone();
            async move { (id, load_ill(&client, id, &url).await) }
        }))
        .buffer_unordered(8)
        .collect()
        .await;
    let map: HashMap<i64, Arc<image::RgbaImage>> =
        found.into_iter().filter_map(|(k, v)| v.map(|v| (k, v))).collect();
    for p in &mut b30.plays {
        let id = p.id.parse::<i64>().unwrap_or(0);
        if let Some(img) = map.get(&id) {
            p.ill = Some(img.clone());
        }
    }
}

/// 调试用：给 `PHIRA_FAKE_B30` 以外的地方留个查询入口时能显式喊难度名
pub fn level_label(level: usize) -> &'static str {
    level_name(level)
}

// ---------------------------------------------------------------- 本地保存

fn user_path() -> Option<PathBuf> {
    crate::dir::root()
        .ok()
        .map(|r| PathBuf::from(r).join("phira_user.txt"))
}

pub fn load_user() -> String {
    user_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|s| clean_query(&s))
        .unwrap_or_default()
}

pub fn save_user(user: &str) {
    if let Some(p) = user_path() {
        let _ = std::fs::write(p, clean_query(user));
    }
}
