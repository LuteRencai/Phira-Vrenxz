// ============================================================================
// 上传成绩模块（由逆向复原附件 score_upload_reconstructed.rs 接入）
// 来源：Phira 0.8.2 Windows 客户端 · phira-main.exe 静态逆向
//       （字符串锚点 + RIP-xref + Capstone 反汇编，函数 RVA 对应关系见
//        phira_upload_score_module_report.md）
// 接入说明：数据结构字段名与顺序沿用复原结果；网络层改用本项目 client 体系
//   （Client::post + recv_raw + CLIENT_TOKEN / API_URL / 登录态检查）。
// ============================================================================

use crate::client::{recv_raw, Client, CLIENT_TOKEN};
use crate::{get_data, get_data_mut, save_data};
use anyhow::{anyhow, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, Utc};
use prpr::scene::RecordUpdateState;
use prpr::task::Task;
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// 数据结构（字段名与顺序均来自 .rdata serde 字段块，0x1d36a28 / 0x1d0f710）
// ---------------------------------------------------------------------------

/// 上传成绩请求体 = 本地成绩记录 ExtAnimRecord 的同构结构
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub id: Option<i64>,          // 本地记录 id（新记录可为空）
    pub player: Option<i64>,      // 玩家 id（登录账号 id）
    pub chart: Option<i64>,       // 谱面 id
    pub score: i64,               // 总分
    pub accuracy: f64,            // 准确率
    pub perfect: i32,             // Perfect 判定数
    pub good: i32,                // Good 判定数
    pub bad: i32,                 // Bad 判定数
    pub miss: i32,                // Miss 判定数
    pub speed: f64,               // 游玩速度
    pub max_combo: i32,           // 最大连击
    pub full_combo: bool,         // 是否 FC
    pub best: bool,               // 是否最佳成绩
    pub mods: Vec<String>,        // 使用的模组（镜像等）
    pub std: Option<String>,      // 标准/平台标识（std score 配套）
    pub std_score: Option<i64>,   // 标准计分
}

/// 上传成绩响应（serde 字段块 0x1d0f710）
#[derive(Debug, Clone, Deserialize)]
pub struct ChartScoreResponse {
    pub chart: i64,               // 谱面 id
    pub token: String,            // 服务器签发的成绩 token（可作凭证/复现）
    pub chart_updated: bool,      // chartUpdated：服务器侧谱面是否有更新
    pub resp: ChartScoreResp,     // Resp 嵌套
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChartScoreResp {
    pub id: i64,                  // 服务器记录 id
    pub exp: f64,                 // 本次获取的经验值
    pub delta: f64,               // Delta：RKS 变化量
    pub new_best: bool,           // newBest：是否新纪录
    pub improvement: f64,         // 提升幅度
    pub new_rks: f64,             // newRks：更新后的 RKS
}

/// 通用 API 响应（登录/上传共用，含 token 刷新；字段块 0x1d45c4c）
/// 保留作通用解析备用；本模块上传响应用 ChartScoreResponse 解析。
#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct ApiResponse {
    pub code: i32,
    pub id: Option<i64>,
    pub exp: Option<f64>,
    pub delta: Option<f64>,
    pub new_best: Option<bool>,
    pub improvement: Option<f64>,
    pub new_rks: Option<f64>,
    pub score: Option<i64>,
    pub token: Option<String>,        // 新 token，需回写登录态
    pub refresh_token: Option<String>,// 新 refreshToken，需回写登录态
}

// ---------------------------------------------------------------------------
// 端点（字符串锚点：0x1d3ca13 / 0x1ce3158）
// ---------------------------------------------------------------------------
const ENDPOINT_PLAY_UPLOAD: &str = "/play/upload";

// ---------------------------------------------------------------------------
// 前置检查（字符串锚点，多语言键）
// ---------------------------------------------------------------------------
// - 离线模式不可上传：           item-offline-sub
// - 谱面需更新：                 "Please update the chart to upload scores" + verify-cksum
// 注：键盘输入模式现在**允许**上传，成绩单独进「键盘游玩排行榜」
// （record JSON 里带 mode=keyboard，服务端按 mode 分榜），不再被拦。

fn ensure_upload_allowed() -> Result<()> {
    let data = crate::get_data();
    if data.config.offline_mode {
        anyhow::bail!("offline mode: score uploading is disabled");
    }
    // [判定预设] 内置（Default）与 Phigros 是同一套窗口（80 / 160 / 220 ms），Phira 是官方社区窗口，
    // 这两类都算正常成绩；只有「自定义窗口」（Custom）是玩家自己改 Perfect/Good/Bad 窗口，等于改判定刷分，
    // 这种局一律不给上传（调用方 song.rs 早已不给上传入口，这里再兜一层）。
    if data.config.judge_preset == prpr::config::JudgePreset::Custom {
        anyhow::bail!("custom judge preset is not allowed to upload scores");
    }
    Ok(())
}

async fn ensure_chart_up_to_date(_chart_id: Option<i64>) -> Result<()> {
    // 校验谱面 checksum（verify-cksum），不匹配则要求更新：
    //   "Please update the chart to upload scores"
    // 本项目 fs 层未暴露对应校验接口，保持占位（上传前不阻塞）。
    Ok(())
}

// ---------------------------------------------------------------------------
// 上传主流程（对应 0x2ae9e0，RVA）
// 请求体按官方上游 phira/src/scene/song.rs 的 /play/upload 实现：
//   Req { chart: i32, token: String /* STANDARD.encode(record_data) */,
//         chart_updated: Option<DateTime<Utc>> }
// 即本地成绩字节不直接作为 JSON body，而是 base64 编码后放在 token 字段。
// 网络层接入：CLIENT 全局已带 Bearer Authorization（build_client），
// Client::post 自动拼接 API_URL；登录态由 CLIENT_TOKEN 是否非空判定。
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UploadReq {
    chart: i32,
    token: String,
    chart_updated: Option<DateTime<Utc>>,
}

/// 上传成绩响应（官方 /play/upload Resp，camelCase）
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadResp {
    id: i32,
    exp_delta: f64,
    new_best: bool,
    improvement: u32,
    new_rks: f32,
}

/// 按配置返回成绩上传服务器 base URL。
/// 成绩上传固定目标：本地穿透服务器（官方服务器已移除）。
///
/// [2026-12-05] 隧道开了「自动 HTTPS」：用 http 访问会被 frp 拦成
/// 501 + 一段"您正试图使用 HTTP 协议访问此隧道"的网页，客户端把这段 HTML
/// 当错误信息弹到结算页（成绩上传失败）。同一端口 54768 的 TLS 是通的
/// （`https://frp-web.com:54768/me` → 401 JSON），所以直连 https 即可。
pub const UPLOAD_BASE: &str = "https://frp-web.com:54768";

fn upload_server_base() -> String {
    UPLOAD_BASE.to_string()
}

pub async fn upload_score(
    record_data: Vec<u8>,
    chart: i32,
    chart_updated: Option<DateTime<Utc>>,
) -> Result<UploadResp> {
    // 1) 前置检查：在线 + 非键盘模式 + 谱面版本校验（verify-cksum）
    ensure_upload_allowed()?;
    ensure_chart_up_to_date(Some(chart as i64)).await?;

    // 上传目标固定为本地穿透服务器（自签证书），确保忽略证书校验并重建 client
    if !crate::get_data().accept_invalid_cert {
        crate::get_data_mut().accept_invalid_cert = true;
        let _ = crate::save_data();
        let _ = crate::client::set_access_token_sync(
            crate::client::CLIENT_TOKEN.load().as_ref().clone().as_deref(),
        );
    }

    // 登录态检查：token 存在才允许上传
    CLIENT_TOKEN
        .load()
        .as_ref()
        .clone()
        .ok_or_else(|| anyhow!("not logged in"))?;

    // 2) 组装请求：POST {upload_server_base}/play/upload，Content-Type: application/json
    let req = UploadReq {
        chart,
        token: STANDARD.encode(record_data),
        chart_updated,
    };
    let resp = recv_raw(Client::post_to(&upload_server_base(), ENDPOINT_PLAY_UPLOAD, &req))
        .await
        .context("upload request failed")?;

    // 3) 解析 UploadResp；失败路径对应 upload-failed 文案
    let parsed: UploadResp = resp
        .json()
        .await
        .context("failed to decode upload response")?;

    Ok(parsed)
}

/// 结算页驱动（字符串锚点：uploading / still-uploading / upload-success / upload-failed / upload-retry）
/// 对应 prpr/src/scene/ending.rs 场景状态机；本次开关接入仅接 submit_score 入口，UI 状态机未启用。
#[allow(dead_code)]
pub enum UploadUiState {
    Idle,
    Uploading,
    StillUploading,
    Success(ChartScoreResponse),
    Failed(String),
}

/// UploadFn 入口：接收结算页 encode_record 产出的本地成绩字节（Vec<u8>），
/// 按官方 /play/upload 请求体（chart + base64 token + chartUpdated）上传，
/// 并转换为结算页所需的 RecordUpdateState。
pub fn submit_score(
    data: Vec<u8>,
    chart: i32,
    chart_updated: Option<DateTime<Utc>>,
) -> Task<Result<RecordUpdateState>> {
    Task::new(async move {
        let resp = upload_score(data, chart, chart_updated).await?;
        Ok(RecordUpdateState {
            best: resp.new_best,
            improvement: resp.improvement,
            gain_exp: resp.exp_delta as f32,
            new_rks: Some(resp.new_rks),
        })
    })
}

/// 确保本地谱面已登记到服务器，返回服务器谱面 id。
/// 命中本地缓存直接返回；否则先 `POST /upload/chart.zip` 传谱面包，再
/// `POST /chart/upload {file}` 登记（create=false 表示服务器已有等价谱面，仍返回其 id）。
async fn ensure_chart_on_server(local_path: &str) -> Result<i32> {
    if let Some(id) = get_data().config.chart_server_ids.get(local_path).copied() {
        if id > 0 {
            return Ok(id);
        }
    }
    // 内置谱面（`:xxx` / `builtin:xxx`）不来自服务器，无对应 chart id，
    // 也没有磁盘目录（拼进路径在 Windows 上是 os error 123）
    if local_path.starts_with(':') || local_path.starts_with("builtin:") {
        return Ok(0);
    }
    CLIENT_TOKEN
        .load()
        .as_ref()
        .clone()
        .ok_or_else(|| anyhow!("not logged in"))?;

    // 自签证书兜底：与成绩上传路径保持一致
    if !get_data().accept_invalid_cert {
        get_data_mut().accept_invalid_cert = true;
        let _ = save_data();
        let _ = crate::client::set_access_token_sync(
            crate::client::CLIENT_TOKEN.load().as_ref().clone().as_deref(),
        );
    }

    // 1) 压包并上传文件
    // [移动端上传] 桌面端写入的谱面路径是 `custom\xxx`（Windows 反斜杠），
    // 数据目录同步到 Android/iOS 后拼出来是 `data/charts/custom\xxx`，
    // 手机上这不是一个存在的目录，compress 直接失败 → 上传无声中断。
    // 统一换成 `/`，并去掉可能重复的前缀。
    let mut rel = local_path.replace('\\', "/");
    let rel = rel.trim_start_matches("./");
    let rel = rel.trim_start_matches('/');
    let rel = rel.strip_prefix("data/charts/").unwrap_or(rel);
    let root = format!("{}/{rel}", crate::dir::charts()?);
    if !std::path::Path::new(&root).exists() {
        anyhow::bail!("谱面目录不存在：{root}");
    }
    let mut chart_bytes = Vec::new();
    crate::scene::song::compress_folder(
        std::path::Path::new(&root),
        &mut std::io::Cursor::new(&mut chart_bytes),
    )
    .with_context(|| format!("压缩谱面失败：{root}"))?;
    let resp = recv_raw(Client::post_raw(UPLOAD_BASE, "/upload/chart.zip", chart_bytes))
        .await
        .context("upload chart file failed")?;
    let val: serde_json::Value = resp.json().await?;
    let file_id = val["id"]
        .as_str()
        .ok_or_else(|| anyhow!("upload response missing id"))?
        .to_string();

    // 2) 登记谱面，拿服务器 chart id
    let resp = recv_raw(Client::post_to(
        UPLOAD_BASE,
        "/chart/upload",
        &serde_json::json!({ "file": file_id }),
    ))
    .await
    .context("chart upload failed")?;
    let chart: serde_json::Value = resp.json().await?;
    let id = chart["id"]
        .as_i64()
        .ok_or_else(|| anyhow!("chart upload response missing id"))? as i32;

    // 3) 缓存映射，后续同一谱面直接复用
    get_data_mut()
        .config
        .chart_server_ids
        .insert(local_path.to_owned(), id);
    let _ = save_data();
    Ok(id)
}

/// 结算页入口（带谱面登记）：本地自定义谱没有服务器 id 时，先把谱面提交到服务器，
/// 再用服务器返回的 id 上传成绩，满足「谱面必须先存在于服务器才能存成绩」。
/// 本地谱面先用 0 占位生成成绩记录，登记到服务器拿到 id 后要把记录里的 `chart`
/// 字段改写成服务器 id；否则服务端按记录里的 chart(=0) 入库，成绩会挂到不存在的谱面上。
fn rewrite_record_chart(data: Vec<u8>, chart_id: i32) -> Vec<u8> {
    let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&data) else {
        return data;
    };
    if let Some(obj) = value.as_object_mut() {
        obj.insert("chart".to_owned(), serde_json::json!(chart_id));
    }
    serde_json::to_vec(&value).unwrap_or(data)
}

/// 结算页入口（带谱面登记）：本地自定义谱没有服务器 id 时，先把谱面提交到服务器，
/// 再用服务器返回的 id 上传成绩，满足「谱面必须先存在于服务器才能存成绩」。
pub fn submit_score_with_chart_registration(
    data: Vec<u8>,
    chart: i32,
    chart_updated: Option<DateTime<Utc>>,
    local_path: Option<String>,
) -> Task<Result<RecordUpdateState>> {
    Task::new(async move {
        let mut chart_id = chart;
        if chart_id <= 0 {
            if let Some(path) = local_path.as_deref() {
                chart_id = ensure_chart_on_server(path).await?;
            }
        }
        if chart_id <= 0 {
            anyhow::bail!("谱面未登记到服务器，无法上传成绩");
        }
        let data = if chart_id != chart {
            rewrite_record_chart(data, chart_id)
        } else {
            data
        };
        let resp = upload_score(data, chart_id, chart_updated).await?;
        Ok(RecordUpdateState {
            best: resp.new_best,
            improvement: resp.improvement,
            gain_exp: resp.exp_delta as f32,
            new_rks: Some(resp.new_rks),
        })
    })
}

#[allow(dead_code)]
#[derive(Debug)]
pub enum UploadError {
    Network(reqwest::Error),
    HttpStatus(reqwest::StatusCode),
    Decode(reqwest::Error),
    ChartOutdated,
    DisabledKeyboard,
    Offline,
}

// ---------------------------------------------------------------------------
// 本地成绩记录（ExtAnimRecord，文件头 28 dd 64 d8）-> 上传 Record 的转换
// 对应 ExtAnimRecord 反序列化函数 0x1d08c0 / 0x1d12a0
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Deserialize)]
pub struct ExtAnimRecord {
    pub id: Option<i64>,
    pub player: Option<i64>,
    pub chart: Option<i64>,
    pub score: i64,
    pub accuracy: f64,
    pub perfect: i32,
    pub good: i32,
    pub bad: i32,
    pub miss: i32,
    pub speed: f64,
    pub max_combo: i32,
    pub full_combo: bool,
    pub best: bool,
    pub mods: Vec<String>,
    pub std: Option<String>,
    pub std_score: Option<i64>,
}

impl From<ExtAnimRecord> for Record {
    fn from(r: ExtAnimRecord) -> Self {
        Record {
            id: r.id,
            player: r.player,
            chart: r.chart,
            score: r.score,
            accuracy: r.accuracy,
            perfect: r.perfect,
            good: r.good,
            bad: r.bad,
            miss: r.miss,
            speed: r.speed,
            max_combo: r.max_combo,
            full_combo: r.full_combo,
            best: r.best,
            mods: r.mods,
            std: r.std,
            std_score: r.std_score,
        }
    }
}
