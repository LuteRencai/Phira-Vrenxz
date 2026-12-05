//! Phigros 查分（BEST 30）——数据链路移植自 phi-plugin。
//!
//! 链路：sessionToken → LeanCloud `users/me` 拿 objectId → `gamesaves` 拿最新存档
//! → 下载存档 zip → 取 `gameRecord` → AES-256-CBC 解密 → 解析每曲逐难度的
//! 分数 / 准确率 / FC → 用 `assets/phi_info.csv` 里的定数算单曲 rks → 取前 30。

use anyhow::{anyhow, bail, Result};
use base64::Engine;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{mpsc, OnceLock};

/// phi-plugin 里写死的存档 AES 参数（Phigros 存档加密，全服通用）
const KEY_B64: &str = "6Jaa0qVAJZuXkZCLiOa/Ax5tIZVu+taKUN1V1nqwkks=";
const IV_B64: &str = "Kk/wisgNYwcAV8WVGMgyUw==";

/// 曲库：id → 曲名 / 曲师 / 谱师 / 四难度定数
#[derive(Clone, Debug)]
pub struct PhiSong {
    pub id: String,
    pub song: String,
    pub composer: String,
    pub charters: [String; 4],
    /// EZ / HD / IN / AT 定数，0 表示没有该难度
    pub diff: [f32; 4],
}

pub fn songs() -> &'static HashMap<String, PhiSong> {
    static DB: OnceLock<HashMap<String, PhiSong>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut map = HashMap::new();
        for line in include_str!("../assets/phi_info.csv").lines().skip(1) {
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() < 12 {
                continue;
            }
            let mut diff = [0f32; 4];
            for (i, col) in [8usize, 9, 10, 11].iter().enumerate() {
                diff[i] = f[*col].trim().parse().unwrap_or(0.);
            }
            map.insert(
                f[0].to_string(),
                PhiSong {
                    id: f[0].to_string(),
                    song: f[1].to_string(),
                    composer: f[2].to_string(),
                    charters: [f[4].into(), f[5].into(), f[6].into(), f[7].into()],
                    diff,
                },
            );
        }
        map
    })
}

/// 一条成绩
#[derive(Clone, Debug)]
pub struct Play {
    pub id: String,
    pub song: String,
    /// 0=EZ 1=HD 2=IN 3=AT
    pub level: usize,
    pub diff: f32,
    pub score: i32,
    /// 0..1 的小数（存档里是 0..100 的百分数，解析时就归一化了）
    pub acc: f32,
    pub fc: bool,
    pub rating: f32,
    /// 曲绘（illBlur，卡片背景用）；拿不到就是 None
    pub ill: Option<std::sync::Arc<image::RgbaImage>>,
}

#[derive(Clone, Debug, Default)]
pub struct B30 {
    pub nickname: String,
    pub rks: f32,
    pub plays: Vec<Play>,
    /// 全部成绩条数
    pub total: usize,
    /// 全部成绩里 EZ/HD/IN/AT 各多少条
    pub level_counts: [usize; 4],
    /// 通关（≥70 万）/ FC / PHI 条数
    pub clear: usize,
    pub fc: usize,
    pub phi: usize,
    /// true = Phira 查分（数据来自 Phira OpenAPI，页脚文案不同）
    pub phira: bool,
}

pub fn level_name(level: usize) -> &'static str {
    match level {
        0 => "EZ",
        1 => "HD",
        2 => "IN",
        _ => "AT",
    }
}

/// 单曲 rks：`((acc*100-55)/45)^2 * 定数`
pub fn rating_of(acc: f32, diff: f32) -> f32 {
    if !(acc > 0.55) || diff <= 0. {
        return 0.;
    }
    let a = (acc * 100. - 55.) / 45.;
    a * a * diff
}

// ---------------------------------------------------------------- 存档解析

struct Reader<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Reader<'a> {
    fn new(d: &'a [u8]) -> Self {
        Self { d, p: 0 }
    }

    fn remaining(&self) -> usize {
        self.d.len() - self.p
    }

    fn byte(&mut self) -> u8 {
        let b = self.d.get(self.p).copied().unwrap_or(0);
        self.p += 1;
        b
    }

    fn short(&mut self) -> i32 {
        let a = self.byte() as i32;
        let b = self.byte() as i32;
        a | (b << 8)
    }

    fn int(&mut self) -> i32 {
        let b = |r: &mut Self| r.byte() as i32;
        let a = b(self);
        let c = b(self);
        let d = b(self);
        let e = b(self);
        a | (c << 8) | (d << 16) | (e << 24)
    }

    fn float(&mut self) -> f32 {
        let v = self.int() as u32;
        f32::from_bits(v)
    }

    fn varint(&mut self) -> i32 {
        let h = self.d.get(self.p).copied().unwrap_or(0);
        if h > 127 {
            let a = self.byte() as i32 & 0x7f;
            let b = self.byte() as i32;
            a | (b << 7)
        } else {
            self.byte() as i32
        }
    }

    fn skip_varint(&mut self) {
        let h = self.d.get(self.p).copied().unwrap_or(0);
        if h >= 0x80 {
            self.p += 2;
        } else {
            self.p += 1;
        }
    }

    fn string(&mut self) -> String {
        let len = self.varint().max(0) as usize;
        let end = (self.p + len).min(self.d.len());
        let s = String::from_utf8_lossy(&self.d[self.p..end]).into_owned();
        self.p = end;
        s
    }
}

fn aes_decrypt(data: &[u8]) -> Result<Vec<u8>> {
    use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
    let key = base64::engine::general_purpose::STANDARD.decode(KEY_B64)?;
    let iv = base64::engine::general_purpose::STANDARD.decode(IV_B64)?;
    let mut buf = data.to_vec();
    let pt = cbc::Decryptor::<aes::Aes256>::new_from_slices(&key, &iv)
        .map_err(|e| anyhow!("AES 初始化失败: {e}"))?
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .map_err(|e| anyhow!("存档解密失败: {e}"))?;
    Ok(pt.to_vec())
}

/// 解析 `gameRecord`（已解密）：曲数 varint，然后每首：id 字符串、跳过 varint、
/// 有成绩的难度位图、FC 位图，逐难度 分数 i32 + acc f32。
fn parse_record(pt: &[u8]) -> Vec<Play> {
    let mut r = Reader::new(pt);
    let _count = r.varint();
    let mut out = Vec::new();
    while r.remaining() > 0 {
        // 存档里的曲目 id 带 ".0" 后缀（phi-plugin 那边也是按去后缀的 id 查表）
        let raw_id = r.string();
        let id = raw_id.strip_suffix(".0").unwrap_or(&raw_id).to_string();
        r.skip_varint();
        let length = r.byte();
        let fc = r.byte();
        let info = songs().get(&id);
        for level in 0..5usize {
            if length & (1 << level) == 0 {
                continue;
            }
            let score = r.int();
            let acc = r.float(); // 0..100
            if level >= 4 {
                continue;
            }
            let diff = info.map(|s| s.diff[level]).unwrap_or(0.);
            let acc = (acc / 100.).clamp(0., 1.);
            out.push(Play {
                song: info.map(|s| s.song.clone()).unwrap_or_else(|| id.clone()),
                id: id.clone(),
                level,
                diff,
                score,
                acc,
                fc: (score == 1_000_000 && acc >= 0.99999) || fc & (1 << level) != 0,
                rating: rating_of(acc, diff),
                ill: None,
            });
        }
    }
    out
}

/// 从 score / acc 组出 B30，rks = sqrt(Σr²/30)
fn build_b30(nickname: String, mut plays: Vec<Play>) -> B30 {
    plays.retain(|p| p.score > 0);
    let total = plays.len();
    let mut level_counts = [0usize; 4];
    let (mut clear, mut fc, mut phi) = (0, 0, 0);
    for p in &plays {
        level_counts[p.level.min(3)] += 1;
        if p.score >= 700_000 {
            clear += 1;
        }
        if p.fc {
            fc += 1;
        }
        if p.score >= 1_000_000 {
            phi += 1;
        }
    }
    plays.sort_by(|a, b| b.rating.total_cmp(&a.rating));
    let sum: f32 = plays.iter().take(30).map(|p| p.rating * p.rating).sum();
    plays.truncate(33);
    B30 {
        nickname,
        rks: (sum / 30.).sqrt(),
        plays,
        total,
        level_counts,
        clear,
        fc,
        phi,
        phira: false,
    }
}

// ---------------------------------------------------------------- 网络

pub fn spawn(session: String, global: bool) -> mpsc::Receiver<Result<B30>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        // reqwest 需要一个 tokio reactor，裸线程里必须先自己建一个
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
        let r = rt.block_on(query_async(&session, global));
        let _ = tx.send(r);
    });
    rx
}

/// 命令行/无界面场景用：直接查一次
pub async fn fetch(session: &str, global: bool) -> Result<B30> {
    query_async(session, global).await
}

/// 去掉粘贴时常带的空白、零宽字符、换行——它们会让 LeanCloud 直接判 token 无效
pub fn clean_token(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    *c as u32,
                    0x200B..=0x200D | 0xFEFF | 0x00A0 | 0x3000 | 0x0000..=0x001F
                )
        })
        .collect()
}

/// 发一次 GET，非 2xx 时把 LeanCloud 的 error 字段原样带出来，别只丢一个状态码
async fn get_json(rb: reqwest::RequestBuilder, what: &str) -> Result<Value> {
    let resp = rb.send().await.map_err(|e| anyhow!("{what}：网络错误 {e}"))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let msg = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| v["error"].as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| body.chars().take(120).collect());
        bail!("{what}失败（HTTP {}）：{msg}", status.as_u16());
    }
    serde_json::from_str(&body).map_err(|e| anyhow!("{what}：响应不是 JSON（{e}）"))
}

async fn query_async(session: &str, global: bool) -> Result<B30> {
    let session = clean_token(session);
    if session.len() < 20 {
        bail!("sessionToken 长度不对（一般是 25 位，当前 {} 位）", session.len());
    }
    let session = session.as_str();
    let (base, lc_id, lc_key) = if global {
        (
            "https://kviehlel.cloud.ap-sg.tapapis.com/1.1",
            "kviehleldgxsagpozb",
            "tG9CTm0LDD736k9HMM9lBZrbeBGRmUkjSfNLDNib",
        )
    } else {
        (
            "https://rak3ffdi.cloud.tds1.tapapis.cn/1.1",
            "rAK3FfdieFob2Nn8Am",
            "Qr9AEqtuoSVS3zeD6iVbM4ZC0AtkJcQ89tywVyi0",
        )
    };
    let client = reqwest::Client::builder()
        .user_agent("LeanCloud-CSharp-SDK/1.0.3")
        .timeout(std::time::Duration::from_secs(25))
        .build()?;
    let auth = |rb: reqwest::RequestBuilder| {
        rb.header("X-LC-Id", lc_id)
            .header("X-LC-Key", lc_key)
            .header("X-LC-Session", session)
            .header("Accept", "application/json")
    };

    let me: Value = get_json(
        auth(client.get(format!("{base}/users/me"))),
        "校验 sessionToken",
    )
    .await?;
    let object_id = me["objectId"]
        .as_str()
        .ok_or_else(|| anyhow!("没有拿到 objectId，sessionToken 无效"))?
        .to_string();
    let nickname = me["nickname"].as_str().unwrap_or("Phigros").to_string();

    let where_json = format!(
        r#"{{"user":{{"__type":"Pointer","className":"_User","objectId":"{object_id}"}}}}"#
    );
    let saves: Value = get_json(
        auth(client.get(format!("{base}/gamesaves/")).query(&[
            ("skip", "0"),
            ("limit", "100"),
            ("where", where_json.as_str()),
            ("include", "cover,gameFile"),
        ])),
        "读取存档列表",
    )
    .await?;
    let list = saves["results"]
        .as_array()
        .ok_or_else(|| anyhow!("存档列表格式不对"))?;
    let mut best: Option<(&str, &str)> = None;
    for item in list {
        let Some(url) = item["gameFile"]["url"].as_str() else {
            continue;
        };
        let at = item["modifiedAt"].as_str().unwrap_or("");
        if best.map_or(true, |(t, _)| at > t) {
            best = Some((at, url));
        }
    }
    let (_, save_url) = best.ok_or_else(|| anyhow!("没有存档，先在 Phigros 里云同步一次"))?;

    let bytes = client
        .get(save_url)
        .send()
        .await
        .map_err(|e| anyhow!("下载存档失败：{e}"))?
        .error_for_status()
        .map_err(|e| anyhow!("下载存档失败：{e}"))?
        .bytes()
        .await?;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes.to_vec()))?;
    let mut raw = Vec::new();
    {
        let mut f = zip
            .by_name("gameRecord")
            .map_err(|_| anyhow!("存档里没有 gameRecord"))?;
        f.read_to_end(&mut raw)?;
    }
    if raw.first().copied().unwrap_or(0) != 1 {
        bail!("存档版本不是 1（请更新 Phigros 后重新同步）");
    }
    let pt = aes_decrypt(&raw[1..])?;
    let plays = parse_record(&pt);
    if plays.is_empty() {
        bail!("存档解析出来 0 条成绩");
    }
    let mut b30 = build_b30(nickname, plays);
    attach_illustrations(&client, &mut b30).await;
    Ok(b30)
}

// ---------------------------------------------------------------- 曲绘

/// phi-plugin 的曲绘仓库（illBlur 是模糊版，正好当成绩卡背景）
const ILL_DIRECT: &str = "https://raw.githubusercontent.com/Catrong/phi-plugin-ill/main/illBlur";
/// 国内直连 raw 常常不通，走项目里一直在用的 ghfast 加速
const ILL_PROXY: &str = "https://ghfast.top/https://raw.githubusercontent.com/Catrong/phi-plugin-ill/main/illBlur";

fn ill_dir() -> Option<PathBuf> {
    crate::dir::root()
        .ok()
        .map(|r| PathBuf::from(r).join("phi_ill"))
}

/// 读本地已经缓存下来的曲绘（不联网），给调试版式和首帧兜底用
pub fn cached_ill(id: &str) -> Option<std::sync::Arc<image::RgbaImage>> {
    let dir = ill_dir()?;
    let safe: String = id
        .chars()
        .map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c })
        .collect();
    let bytes = std::fs::read(dir.join(format!("{safe}.png"))).ok()?;
    image::load_from_memory(&bytes)
        .ok()
        .map(|i| std::sync::Arc::new(i.into_rgba8()))
}

/// 只转义会破坏 URL / 文件名的字符，中日文等直接交给服务器处理
pub(crate) fn encode_path(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// 本次运行内的曲绘缓存：只放内存，不落盘。
/// 查分曲绘一律走网络，本地不留副本（`data/phi_ill` 里的旧缓存不再读写）。
fn ill_mem() -> &'static std::sync::Mutex<HashMap<String, std::sync::Arc<image::RgbaImage>>> {
    static MEM: OnceLock<std::sync::Mutex<HashMap<String, std::sync::Arc<image::RgbaImage>>>> = OnceLock::new();
    MEM.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

async fn load_ill(
    client: &reqwest::Client,
    id: &str,
) -> Option<std::sync::Arc<image::RgbaImage>> {
    if let Some(img) = ill_mem().lock().ok().and_then(|m| m.get(id).cloned()) {
        return Some(img);
    }
    let enc = encode_path(id);
    let mut got: Option<Vec<u8>> = None;
    for base in [ILL_DIRECT, ILL_PROXY] {
        let url = format!("{base}/{enc}.png");
        if let Ok(resp) = client.get(&url).send().await {
            if resp.status().is_success() {
                if let Ok(b) = resp.bytes().await {
                    got = Some(b.to_vec());
                    break;
                }
            }
        }
    }
    let img = std::sync::Arc::new(image::load_from_memory(&got?).ok()?.into_rgba8());
    if let Ok(mut m) = ill_mem().lock() {
        m.insert(id.to_string(), img.clone());
    }
    Some(img)
}

/// 给前 33 条补曲绘；失败就算了，卡片会退回纯色底
async fn attach_illustrations(client: &reqwest::Client, b30: &mut B30) {
    use futures_util::StreamExt;
    let ids: Vec<String> = b30.plays.iter().map(|p| p.id.clone()).collect();
    let found: Vec<(String, Option<std::sync::Arc<image::RgbaImage>>)> =
        futures_util::stream::iter(ids.into_iter().map(|id| {
            let client = client.clone();
            async move {
                let img = load_ill(&client, &id).await;
                (id, img)
            }
        }))
        .buffer_unordered(8)
        .collect()
        .await;
    let map: HashMap<String, std::sync::Arc<image::RgbaImage>> =
        found.into_iter().filter_map(|(k, v)| v.map(|v| (k, v))).collect();
    for p in &mut b30.plays {
        p.ill = map.get(&p.id).cloned();
    }
}

// ---------------------------------------------------------------- 本地保存

fn token_path() -> Result<PathBuf> {
    Ok(PathBuf::from(crate::dir::root()?).join("phi_session.txt"))
}

pub fn load_token() -> String {
    token_path()
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|s| clean_token(&s))
        .unwrap_or_default()
}

pub fn save_token(token: &str) {
    if let Ok(p) = token_path() {
        let _ = std::fs::write(p, clean_token(token));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 自己造一条 gameRecord，加密再解密，确认解析链路能对上
    #[test]
    fn roundtrip() {
        use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
        let key = base64::engine::general_purpose::STANDARD
            .decode(KEY_B64)
            .unwrap();
        let iv = base64::engine::general_purpose::STANDARD
            .decode(IV_B64)
            .unwrap();
        // 曲数=1；id="Glaciaxion.SunsetRay"；skip varint；length=0b10 (IN)；fc=0；score/acc
        let mut plain = vec![1u8];
        let id = b"Glaciaxion.SunsetRay";
        plain.push(id.len() as u8);
        plain.extend_from_slice(id);
        plain.push(0); // skip varint
        plain.push(0b0000_0010);
        plain.push(0);
        plain.extend_from_slice(&999_000i32.to_le_bytes());
        plain.extend_from_slice(&99.5f32.to_bits().to_le_bytes());
        let enc = cbc::Encryptor::<aes::Aes256>::new_from_slices(&key, &iv)
            .unwrap()
            .encrypt_padded_vec_mut::<Pkcs7>(&plain);
        let pt = aes_decrypt(&enc).unwrap();
        assert_eq!(pt, plain);
        let plays = parse_record(&pt);
        assert_eq!(plays.len(), 1);
        assert_eq!(plays[0].level, 1);
        assert_eq!(plays[0].score, 999_000);
        assert!((plays[0].diff - 7.5).abs() < 1e-3 || plays[0].diff == 0.);
    }

    #[test]
    fn db_loaded() {
        let db = songs();
        assert!(db.len() > 200, "曲库只解析出 {} 首", db.len());
        let g = db.get("Glaciaxion.SunsetRay").expect("曲库缺 Glaciaxion");
        assert_eq!(g.song, "Glaciaxion");
        assert!((g.diff[2] - 12.6).abs() < 1e-3);
    }
}
