//! 作弊证据上报：协议与游戏 `anticheat.rs::report` 完全一致。
//!
//! `POST {server}/device/report`，body：
//! `{ machine, platform, version, cheat, sig }`，
//! `sig = sha256("PhiraVrenxz::anticheat::v1::2026" | machine | cheat)`。
//! 服务端用同一个密钥验签，防止有人伪造别人的机器码来陷害。

use std::path::Path;
use std::time::Duration;

use sha2::{Digest, Sha256};

/// 默认封禁服务器（与游戏 `score_upload::UPLOAD_BASE` 同一个地址）
pub const DEFAULT_SERVER: &str = "https://frp-web.com:54768";

/// 上报签名用的固定密钥（服务端同款）
const CHEAT_SECRET: &str = "PhiraVrenxz::anticheat::v1::2026";

pub fn server_base() -> String {
    std::env::var("PHIRA_BAN_SERVER")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_SERVER.to_owned())
}

/// 上报签名：sha256(secret | machine | evidence)
pub fn sign(machine: &str, evidence: &str) -> String {
    let mut h = Sha256::new();
    h.update(CHEAT_SECRET.as_bytes());
    h.update(b"|");
    h.update(machine.as_bytes());
    h.update(b"|");
    h.update(evidence.as_bytes());
    hex::encode(h.finalize())
}

/// 上报一次作弊证据，最多重试 3 次（间隔 3 秒）
pub fn report(evidence: &str, data_dir: Option<&Path>) -> anyhow::Result<()> {
    let base = server_base();
    if base.trim().is_empty() {
        anyhow::bail!("服务器地址为空");
    }
    let url = format!("{}/device/report", base.trim_end_matches('/'));

    let machine = crate::ban::machine_code(data_dir);
    let sig = sign(&machine, evidence);
    let body = serde_json::json!({
        "machine": machine,
        "platform": std::env::consts::OS,
        "version": crate::APP_VERSION,
        "cheat": evidence,
        "sig": sig,
    });

    // 本地穿透服务器是自签证书，这里不校验
    let client = reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(true)
        .timeout(Duration::from_secs(8))
        .build()?;

    let mut last = String::from("未知错误");
    for attempt in 0..3 {
        match client.post(&url).json(&body).send() {
            Ok(resp) if resp.status().is_success() => return Ok(()),
            Ok(resp) => last = format!("HTTP {}", resp.status()),
            Err(err) => last = format!("{err}"),
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_secs(3));
        }
    }
    anyhow::bail!("{last}")
}
