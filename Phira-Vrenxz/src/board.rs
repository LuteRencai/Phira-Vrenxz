//! 本地成绩服务器的 RKS 排行榜。
//!
//! 数据来自 `GET /leaderboard`（服务端按 best 20 加权算好的总 rks），
//! 只读、不需要登录。

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::sync::mpsc;
use std::time::Duration;

#[derive(Clone, Debug, Deserialize)]
pub struct BoardRow {
    pub rank: usize,
    pub player: i64,
    pub name: String,
    pub rks: f32,
    #[serde(default)]
    pub best: f32,
    #[serde(default)]
    pub plays: i64,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Deserialize)]
struct Resp {
    #[serde(default)]
    leaderboard: Vec<BoardRow>,
}

const TOP_N: usize = 50;

/// 自己服务器上的一条成绩（/my/b30 里的一条）
#[derive(Clone, Debug, Deserialize)]
pub struct MineRecord {
    pub chart: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub diff: f32,
    #[serde(default)]
    pub score: i64,
    #[serde(default)]
    pub accuracy: f32,
    #[serde(default)]
    pub rating: f32,
    #[serde(default)]
    pub full_combo: bool,
}

/// 自己的 rks + Best 30
#[derive(Clone, Debug, Deserialize)]
pub struct MyB30 {
    pub player: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub rks: f32,
    #[serde(default)]
    pub best: f32,
    #[serde(default)]
    pub plays: i64,
    #[serde(default)]
    pub rank: i64,
    #[serde(default)]
    pub records: Vec<MineRecord>,
}

/// 拉自己的成绩：需要本地账号的 Bearer token
pub fn spawn_mine(token: String) -> mpsc::Receiver<Result<MyB30>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => {
                let _ = tx.send(Err(anyhow::anyhow!("初始化网络运行时失败：{e}")));
                return;
            }
        };
        let r = rt.block_on(fetch_mine(&token));
        let _ = tx.send(r);
    });
    rx
}

async fn fetch_mine(token: &str) -> Result<MyB30> {
    if token.trim().is_empty() {
        bail!("先登录本地账号，才能读自己服务器上的 rks");
    }
    let base = crate::ban::server_base();
    if base.trim().is_empty() {
        bail!("没有配置成绩服务器");
    }
    let url = format!("{}/my/b30", base.trim_end_matches('/'));
    let client = crate::client::local_client();
    let resp = client
        .get(&url)
        .bearer_auth(token)
        .send()
        .await
        .context("连不上成绩服务器")?;
    if !resp.status().is_success() {
        bail!("查询失败：HTTP {}", resp.status());
    }
    resp.json().await.context("成绩返回格式不对")
}

/// 后台线程拉一次排行榜，结果从 channel 回来（和 phiscore / phirascore 同样的用法）
/// `mode`：normal 普通 / keyboard 键盘游玩 / hp1 / hp20 / hp50 / hp100 / hp200
pub fn spawn(mode: &str) -> mpsc::Receiver<Result<Vec<BoardRow>>> {
    let mode = mode.to_string();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => {
                let _ = tx.send(Err(anyhow::anyhow!("初始化网络运行时失败：{e}")));
                return;
            }
        };
        let r = rt.block_on(fetch(&mode));
        let _ = tx.send(r);
    });
    rx
}

async fn fetch(mode: &str) -> Result<Vec<BoardRow>> {
    let base = crate::ban::server_base();
    if base.trim().is_empty() {
        bail!("没有配置成绩服务器");
    }
    let url = format!(
        "{}/leaderboard?n={TOP_N}&mode={}",
        base.trim_end_matches('/'),
        mode
    );
    let client = crate::client::local_client();
    let resp = client
        .get(&url)
        .send()
        .await
        .context("连不上成绩服务器")?;
    if !resp.status().is_success() {
        bail!("排行榜返回 HTTP {}", resp.status());
    }
    let data: Resp = resp.json().await.context("排行榜返回格式不对")?;
    Ok(data.leaderboard)
}
