
mod model;
pub use model::*;
use tracing::debug;

use crate::{data::SavedAccount, get_data, get_data_mut, save_data};
use anyhow::{anyhow, bail, Context, Result};
use arc_swap::ArcSwap;
use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use once_cell::sync::Lazy;
use prpr::scene::SimpleRecord;
use prpr_l10n::LANG_IDENTS;
use reqwest::{header, ClientBuilder, Method, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{borrow::Cow, collections::HashMap, marker::PhantomData, sync::Arc};

pub static CLIENT_TOKEN: Lazy<ArcSwap<Option<String>>> = Lazy::new(|| ArcSwap::from_pointee(None));

static CLIENT: Lazy<ArcSwap<reqwest::Client>> = Lazy::new(|| ArcSwap::from_pointee(basic_client_builder().build().unwrap()));

pub struct Client;

pub const API_URL: &str = "https://phira.5wyxi.com";

pub fn basic_client_builder() -> ClientBuilder {
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if let Some(_cid) = attempt.url().as_str().strip_prefix("anys://") {
            attempt.stop()
        } else {
            attempt.follow()
        }
    });
    let mut builder = reqwest::ClientBuilder::new().redirect(policy);
    if get_data().accept_invalid_cert {
        builder = builder.danger_accept_invalid_certs(true);
    }
    builder
}

fn client_locale() -> String {
    get_data().language.clone().unwrap_or(LANG_IDENTS[0].to_string())
}

/// 自建服务器 / frp 隧道专用 client：一间一连接、不复用。
///
/// SakuraFrp 会把 HTTP/1.0 的响应行改写成 `HTTP/1.1` 并抹掉 `Connection: close`，
/// reqwest 因此以为连接还能复用，把下一个请求（登录后紧接的 `/me`）发到 frp 侧
/// 已经关掉的后端连接上，读到的 body 会在半截处 EOF
/// （`premature end of input`）。这里直接禁止空闲连接复用，代价可以忽略。
static LOCAL_CLIENT: Lazy<ArcSwap<reqwest::Client>> =
    Lazy::new(|| ArcSwap::from_pointee(build_local_client_inner(None)));

fn build_local_client_inner(access_token: Option<&str>) -> reqwest::Client {
    // 不读 get_data()：探针/自检可能在数据加载之前就跑起来。
    let mut headers = header::HeaderMap::new();
    if let Some(token) = access_token {
        if let Ok(mut auth_value) = header::HeaderValue::from_str(&format!("Bearer {token}")) {
            auth_value.set_sensitive(true);
            headers.insert(header::AUTHORIZATION, auth_value);
        }
    }
    reqwest::ClientBuilder::new()
        .danger_accept_invalid_certs(true)
        .http1_only()
        .pool_max_idle_per_host(0)
        .timeout(std::time::Duration::from_secs(60))
        .default_headers(headers)
        .build()
        .unwrap_or_default()
}

/// 取自建服务器用的 client（已带当前登录 token）。
pub fn local_client() -> Arc<reqwest::Client> {
    LOCAL_CLIENT.load().clone()
}

fn build_client(access_token: Option<&str>) -> Result<Arc<reqwest::Client>> {
    CLIENT_TOKEN.store(access_token.map(str::to_owned).into());
    LOCAL_CLIENT.store(Arc::new(build_local_client_inner(access_token)));
    let mut headers = header::HeaderMap::new();
    headers.append(header::ACCEPT_LANGUAGE, header::HeaderValue::from_str(&client_locale())?);
    if let Some(token) = access_token {
        let mut auth_value = header::HeaderValue::from_str(&format!("Bearer {token}"))?;
        auth_value.set_sensitive(true);
        headers.insert(header::AUTHORIZATION, auth_value);
    }
    Ok(basic_client_builder().default_headers(headers).build()?.into())
}

pub fn set_access_token_sync(access_token: Option<&str>) -> Result<()> {
    CLIENT.store(build_client(access_token)?);
    Ok(())
}

async fn set_access_token(access_token: &str) -> Result<()> {
    CLIENT.store(build_client(Some(access_token))?);
    Ok(())
}

/// 调试：`PHIRA_NET_PROBE=<url>` 时只发一次请求，把状态/协议版本/body 写到
/// `PHIRA_PROBE_OUT`（默认 net_probe.txt）后退出，用于排查隧道返回被截断。
pub fn net_probe() -> bool {
    let Ok(url) = std::env::var("PHIRA_NET_PROBE") else {
        return false;
    };
    let token = std::env::var("PHIRA_PROBE_TOKEN").unwrap_or_default();
    let out = std::env::var("PHIRA_PROBE_OUT").unwrap_or_else(|_| "net_probe.txt".to_string());
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(err) => {
            let _ = std::fs::write(&out, format!("runtime error: {err}"));
            return true;
        }
    };
    let text = rt.block_on(async move {
        // PHIRA_PROBE_LEGACY=1 时用「默认协商（可能走 h2）」的 client，用来对比。
        let client = if std::env::var_os("PHIRA_PROBE_LEGACY").is_some() {
            reqwest::ClientBuilder::new()
                .danger_accept_invalid_certs(true)
                .build()
                .unwrap_or_else(|_| local_client().as_ref().clone())
        } else {
            local_client().as_ref().clone()
        };
        let mut log = String::new();
        // PHIRA_PROBE_SEQ=1 时复刻登录流程：先 POST /login，再 GET /me（同一个 client）。
        if std::env::var_os("PHIRA_PROBE_SEQ").is_some() {
            let login_url = url.replace("/me", "/login");
            let user = std::env::var("PHIRA_PROBE_USER").unwrap_or_default();
            let pwd = std::env::var("PHIRA_PROBE_PWD").unwrap_or_default();
            let resp = client
                .post(&login_url)
                .json(&serde_json::json!({ "email": user, "password": pwd }))
                .send()
                .await;
            match resp {
                Ok(r) => {
                    let status = r.status();
                    let version = r.version();
                    let body = r.text().await.unwrap_or_default();
                    log.push_str(&format!("login status={status} version={version:?} bytes={}\n", body.len()));
                }
                Err(err) => log.push_str(&format!("login error: {err:#}\n")),
            }
        }
        let mut req = client.get(&url).header(header::ACCEPT, "application/json");
        if !token.is_empty() {
            req = req.bearer_auth(token);
        }
        match req.send().await {
            Ok(resp) => {
                let status = resp.status();
                let version = resp.version();
                match resp.text().await {
                    Ok(t) => {
                        log.push_str(&format!("me status={status} version={version:?} bytes={} body={t}", t.len()));
                        if std::env::var_os("PHIRA_PROBE_PARSE_USER").is_some() {
                            log.push_str(&format!(
                                "\nparse<User> = {:?}",
                                serde_json::from_str::<User>(&t).map(|u| (u.id, u.name, u.rks))
                            ));
                        }
                    }
                    Err(err) => log.push_str(&format!("me status={status} version={version:?} read error: {err:#}")),
                }
            }
            Err(err) => log.push_str(&format!("me send error: {err:#}")),
        }
        log
    });
    let _ = std::fs::write(&out, text);
    true
}

/// 往 `data/net_debug.log` 追加一行网络诊断（排查隧道返回被截断）。
fn debug_log(msg: &str) {
    let Ok(root) = crate::dir::root() else {
        return;
    };
    let path = format!("{root}/net_debug.log");
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{secs}] {msg}");
    }
}

/// 读 JSON 响应，并把协议版本、Content-Length、实际字节数、尾部片段记进日志。
async fn read_json_logged<T: serde::de::DeserializeOwned>(resp: Response, tag: &str) -> Result<T> {
    let status = resp.status();
    let version = resp.version();
    let hdr_len = resp
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("-")
        .to_owned();
    let hdr_te = resp
        .headers()
        .get(header::TRANSFER_ENCODING)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("-")
        .to_owned();
    let text = resp.text().await.context("读取响应失败")?;
    let tail: String = {
        let chars: Vec<char> = text.chars().collect();
        chars[chars.len().saturating_sub(60)..].iter().collect()
    };
    debug_log(&format!(
        "{tag} status={status} version={version:?} hdr_len={hdr_len} te={hdr_te} bytes={} tail={tail:?}",
        text.len()
    ));
    serde_json::from_str::<T>(&text).map_err(|err| {
        anyhow!("{tag} 返回不完整（收到 {} 字节，尾部 {tail:?}）：{err}", text.len())
    })
}

pub async fn recv_raw(request: RequestBuilder) -> Result<Response> {
    let response = request.send().await?;
    if !response.status().is_success() {
        let status = response.status().as_str().to_owned();
        let text = response.text().await.context("failed to receive text")?;
        if let Ok(what) = serde_json::from_str::<serde_json::Value>(&text) {
            if let Some(detail) = what["error"].as_str() {
                bail!("request failed ({status}): {detail}");
            }
        }
        // 返回 HTML 说明请求根本没打到 API（典型是 frp 隧道的「自动 HTTPS」把
        // http 访问拦成重定向网页）。整段标记塞进弹窗没意义，给一句能看懂的。
        if text.trim_start().starts_with('<') {
            bail!("request failed ({status}): 服务器返回的是网页而不是 JSON，检查隧道地址是不是应该用 https");
        }
        bail!("request failed ({status}): {text}");
    }
    Ok(response)
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum LoginParams<'a> {
    Password {
        email: &'a str,
        password: &'a str,
    },
    RefreshToken {
        #[serde(rename = "refreshToken")]
        token: &'a str,
    },
}

#[cfg(feature = "hykb")]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoginResp {
    id: i32,
    token: String,
    refresh_token: String,
}

#[cfg(feature = "hykb")]
#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
enum HykbLoginResp {
    Ok {
        #[serde(flatten)]
        login: LoginResp,
    },
    NeedChoice {
        hykb_token: String,
    },
}

#[cfg(feature = "hykb")]
pub enum HykbLoginOutcome {

    LoggedIn,

    NeedChoice { hykb_token: String },
}

impl Client {
    #[inline]
    pub fn get(path: impl AsRef<str>) -> RequestBuilder {
        Self::request(Method::GET, path)
    }

    #[inline]
    pub fn post<T: Serialize>(path: impl AsRef<str>, data: &T) -> RequestBuilder {
        Self::request(Method::POST, path).json(data)
    }

    /// 向指定 base URL 发起 POST（用于自定义成绩上传服务器，绕过固定 API_URL）。
    #[inline]
    pub fn post_to<T: Serialize>(base: &str, path: impl AsRef<str>, data: &T) -> RequestBuilder {
        local_client().post(base.to_string() + path.as_ref()).json(data)
    }

    /// 向指定 base URL 发起 GET（用于自定义服务器拉取排行榜，绕过固定 API_URL）。
    #[inline]
    pub fn get_to(base: &str, path: impl AsRef<str>) -> RequestBuilder {
        local_client().get(base.to_string() + path.as_ref())
    }

    #[inline]
    pub fn delete(path: impl AsRef<str>) -> RequestBuilder {
        Self::request(Method::DELETE, path)
    }

    pub fn request(method: Method, path: impl AsRef<str>) -> RequestBuilder {
        CLIENT.load().request(method, API_URL.to_string() + path.as_ref())
    }

    pub fn clear_cache<T: Object + 'static>(id: i32) -> Result<bool> {
        let map = obtain_map_cache::<T>();
        let mut guard = map.lock().unwrap();
        let Some(actual_map) = guard.downcast_mut::<ObjectMap<T>>() else {
            unreachable!()
        };
        Ok(actual_map.pop(&id).is_some())
    }

    pub async fn load<T: Object + 'static>(id: i32) -> Result<Arc<T>> {
        {
            let map = obtain_map_cache::<T>();
            let mut guard = map.lock().unwrap();
            let Some(actual_map) = guard.downcast_mut::<ObjectMap<T>>() else {
                unreachable!()
            };
            if let Some(value) = actual_map.get(&id) {
                return Ok(Arc::clone(value));
            }
            drop(guard);
            drop(map);
        }
        Self::fetch(id).await
    }

    pub async fn fetch<T: Object + 'static>(id: i32) -> Result<Arc<T>> {
        Self::fetch_opt(id).await?.ok_or_else(|| anyhow!("entry not found"))
    }

    pub async fn fetch_opt<T: Object + 'static>(id: i32) -> Result<Option<Arc<T>>> {
        let value = Client::fetch_inner::<T>(id).await?;
        let Some(value) = value else { return Ok(None) };
        let value = Arc::new(value);
        let map = obtain_map_cache::<T>();
        let mut guard = map.lock().unwrap();
        let Some(actual_map) = guard.downcast_mut::<ObjectMap<T>>() else {
            unreachable!()
        };
        actual_map.put(id, Arc::clone(&value));
        Ok(Some(value))
    }

    async fn fetch_inner<T: Object>(id: i32) -> Result<Option<T>> {
        let resp = Self::get(format!("/{}/{id}", T::QUERY_PATH)).send().await?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !resp.status().is_success() {
            let status = resp.status().as_str().to_owned();
            let text = resp.text().await.context("failed to receive text")?;
            if let Ok(what) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(detail) = what["error"].as_str() {
                    bail!("request failed ({status}): {detail}");
                }
            }
            bail!("request failed ({status}): {text}");
        }
        Ok(Some(resp.json().await?))
    }

    pub fn query<T: Object>() -> QueryBuilder<T> {
        QueryBuilder {
            queries: HashMap::new(),
            page: None,
            suffix: "",
            _phantom: PhantomData,
        }
    }

    pub async fn register(email: &str, username: &str, password: &str) -> Result<()> {
        recv_raw(Self::post(
            "/register",
            &json!({
                "email": email,
                "name": username,
                "password": password,
            }),
        ))
        .await?;
        Ok(())
    }

    pub async fn login(params: LoginParams<'_>) -> Result<()> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct FullLoginParams<'a> {
            #[serde(flatten)]
            inner: LoginParams<'a>,
            #[serde(rename = "clientVersion")]
            client_version: &'static str,
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Resp {
            id: i32,
            token: String,
            refresh_token: String,
        }
        let resp: Resp = recv_raw(Self::post(
            "/login",
            &FullLoginParams {
                inner: params,
                client_version: env!("CARGO_PKG_VERSION"),
            },
        ))
        .await?
        .json()
        .await?;

        Self::store_login(resp.id, resp.token, resp.refresh_token, false).await?;
        Ok(())
    }

    /// 登录成功后落盘：按「这次登录实际拿到的 id + token」写进账号列表。
    ///
    /// 凭据必须跟着「id + 是否 PV 服号」走：同一个号重登要刷新 token，不同号之间绝不能互相覆盖
    /// （PV 服编号和官方编号是两套体系，只按 id 匹配会撞号；以前是拿“当前 me + 当前 tokens”
    /// 去凑，登录面板被提前关掉时会把别的号的 token 盖掉，那个号从此切不过去）。
    async fn store_login(id: i32, token: String, refresh_token: String, local: bool) -> Result<()> {
        set_access_token(&token).await?;
        {
            let data = get_data_mut();
            match data.saved_accounts.iter_mut().find(|it| it.id == id && it.local == local) {
                Some(it) => {
                    it.token = token.clone();
                    it.refresh_token = refresh_token.clone();
                }
                None => data.saved_accounts.push(SavedAccount {
                    id,
                    name: String::new(),
                    rks: 0.,
                    token: token.clone(),
                    refresh_token: refresh_token.clone(),
                    local,
                    avatar: None,
                }),
            }
            data.tokens = Some((token, refresh_token));
        }
        save_data()?;
        Ok(())
    }

    #[cfg(feature = "hykb")]

    pub async fn login_hykb(uid: i64, access_token: &str) -> Result<HykbLoginOutcome> {
        let resp: HykbLoginResp = recv_raw(Self::post(
            "/login/hykb",
            &json!({
                "hykbUid": uid,
                "accessToken": access_token,
            }),
        ))
        .await?
        .json()
        .await?;
        match resp {
            HykbLoginResp::Ok { login } => {
                Self::store_login(login.id, login.token, login.refresh_token, false).await?;
                Ok(HykbLoginOutcome::LoggedIn)
            }
            HykbLoginResp::NeedChoice { hykb_token } => Ok(HykbLoginOutcome::NeedChoice { hykb_token }),
        }
    }

    #[cfg(feature = "hykb")]

    pub async fn login_hykb_register(hykb_token: &str, username: &str) -> Result<()> {
        let resp: LoginResp = recv_raw(Self::post(
            "/login/hykb/register",
            &json!({
                "hykbToken": hykb_token,
                "nick": username,
            }),
        ))
        .await?
        .json()
        .await?;
        Self::store_login(resp.id, resp.token, resp.refresh_token, false).await?;
        Ok(())
    }

    #[cfg(feature = "hykb")]

    pub async fn login_hykb_claim(hykb_token: &str, email: &str, password: &str) -> Result<()> {
        let resp: LoginResp = recv_raw(Self::post(
            "/login/hykb/claim",
            &json!({
                "hykbToken": hykb_token,
                "email": email,
                "password": password,
            }),
        ))
        .await?
        .json()
        .await?;
        Self::store_login(resp.id, resp.token, resp.refresh_token, false).await?;
        Ok(())
    }

    #[cfg(feature = "hykb")]

    pub async fn bind_hykb(uid: i64, access_token: &str) -> Result<()> {
        recv_raw(Self::post(
            "/me/bind-hykb",
            &json!({
                "hykbUid": uid,
                "accessToken": access_token,
            }),
        ))
        .await?;
        Ok(())
    }

    #[cfg(feature = "hykb")]

    pub async fn unbind_hykb() -> Result<()> {
        recv_raw(Self::post("/me/unbind-hykb", &())).await?;
        Ok(())
    }

    #[cfg(feature = "hykb")]

    pub async fn transfer_request(email: &str) -> Result<()> {
        recv_raw(Self::post("/me/transfer-request", &json!({ "email": email }))).await?;
        Ok(())
    }

    pub async fn get_me() -> Result<User> {
        let user: User = Self::get_me_unchecked().await?;

        #[cfg(feature = "hykb")]
        if user.hykb_uid.is_none() {
            get_data_mut().me = None;
            get_data_mut().tokens = None;
            get_data_mut().local_account = false;
            save_data()?;
            crate::sync_data();
            bail!("{}", crate::ttl!("hykb-not-bound-logout"));
        }
        Ok(user)
    }

    pub async fn get_me_unchecked() -> Result<User> {
        Ok(recv_raw(Self::get("/me")).await?.json().await?)
    }

    pub async fn best_record(id: i32) -> Result<SimpleRecord> {
        Ok(recv_raw(Self::get(format!("/record/best/{id}"))).await?.json().await?)
    }

    pub async fn upload_file(name: &str, bytes: Vec<u8>) -> Result<String> {
        #[derive(Deserialize)]
        struct Resp {
            id: String,
        }
        let resp: Resp = recv_raw(Self::request(Method::POST, format!("/upload/{name}")).body(bytes))
            .await?
            .json()
            .await?;
        Ok(resp.id)
    }

    /// 向指定 base URL 发起 raw body POST（用于上传谱面 zip 等），携带全局鉴权头。
    #[inline]
    pub fn post_raw(base: &str, path: impl AsRef<str>, body: Vec<u8>) -> RequestBuilder {
        local_client()
            .post(base.to_string() + path.as_ref())
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .body(body)
    }

    /// PV服注册前先要邮箱验证码：POST {UPLOAD_BASE}/auth/email/code {email,purpose}。
    /// 成功返回服务端给的一句提示（“验证码已发到 xxx，10 分钟内有效”）。
    pub async fn request_register_code(email: &str) -> Result<String> {
        Self::ensure_local_client().await?;
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            message: String,
        }
        let resp: Resp = recv_raw(Self::post_to(
            crate::score_upload::UPLOAD_BASE,
            "/auth/email/code",
            &json!({
                "email": email,
                "purpose": "register",
            }),
        ))
        .await?
        .json()
        .await?;
        Ok(resp.message)
    }

    /// PV服注册：POST {UPLOAD_BASE}/auth/register {email,password,nick,code}，
    /// 成功返回并落盘本地会话（id/token/refreshToken），协议对齐本地 server.py。
    pub async fn register_local(email: &str, username: &str, password: &str, code: &str) -> Result<()> {
        Self::ensure_local_client().await?;
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Resp {
            id: i32,
            token: String,
            refresh_token: String,
        }
        let resp: Resp = recv_raw(Self::post_to(
            crate::score_upload::UPLOAD_BASE,
            "/auth/register",
            &json!({
                "email": email,
                "nick": username,
                "password": password,
                "code": code,
            }),
        ))
        .await?
        .json()
        .await?;
        // PV 服注册：拿到的就是 PV 服账号
        Self::store_login(resp.id, resp.token, resp.refresh_token, true).await?;
        Ok(())
    }

    /// PV服登录：POST {UPLOAD_BASE}/login {email,password,clientVersion}，
    /// 成功返回并落盘本地会话（id/token/refreshToken），协议对齐本地 server.py。
    pub async fn login_local(email: &str, password: &str) -> Result<()> {
        Self::ensure_local_client().await?;
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Resp {
            id: i32,
            token: String,
            refresh_token: String,
        }
        let resp = recv_raw(Self::post_to(
            crate::score_upload::UPLOAD_BASE,
            "/login",
            &json!({
                "email": email,
                "password": password,
                "clientVersion": env!("CARGO_PKG_VERSION"),
            }),
        ))
        .await?;
        let logged = read_json_logged::<Resp>(resp, "POST /login").await?;
        Self::store_login(logged.id, logged.token, logged.refresh_token, true).await?;
        Ok(())
    }

    /// 账号列表里按「id + 是否 PV 服号」定位一条记录。
    ///
    /// id 单独不能当键：PV 服自己的编号（1、2、3…）和 Phira 官方编号是两套体系，
    /// 一旦撞号，按 id 匹配会把一个号的 token 写到另一个号头上，那个号从此切不过去。
    fn saved_account_index(id: i32, local: bool) -> Option<usize> {
        get_data()
            .saved_accounts
            .iter()
            .position(|it| it.id == id && it.local == local)
    }

    /// 去掉账号列表里 (id, local) 完全重复的记录（保留靠后、也就是较新的一条）。
    ///
    /// 老版本在登录回调被打断时会多写一条「同一个号、local 标错」的记录，
    /// 列表里就会出现两个一模一样的账号，点错那个切换必失败。
    fn dedupe_accounts() -> bool {
        let data = get_data_mut();
        let mut seen = std::collections::HashSet::new();
        let mut keep = vec![true; data.saved_accounts.len()];
        for i in (0..data.saved_accounts.len()).rev() {
            if !seen.insert((data.saved_accounts[i].id, data.saved_accounts[i].local)) {
                keep[i] = false;
            }
        }
        let changed = keep.iter().any(|it| !*it);
        if changed {
            let mut i = 0;
            data.saved_accounts.retain(|_| {
                let k = keep[i];
                i += 1;
                k
            });
        }
        changed
    }

    /// 记录里的 id 跟 token 换出来的真实身份不一致时，把这条记录改正过来。
    ///
    /// 账号列表里的 id 会被写错（PV 编号和官方编号撞号、登录回调被打断时拿错了 me），
    /// 以前这种记录一点就报「返回的账号与所选不符」、只能重新输密码。现在直接按 token
    /// 的真实身份重挂：目标 id 已有记录就合并凭据过去，没有就原地改 id。
    fn rekey_account(id: i32, local: bool, me: &User) {
        let data = get_data_mut();
        let tokens = data.tokens.clone();
        if id == me.id {
            return;
        }
        let Some(src) = data
            .saved_accounts
            .iter()
            .position(|it| it.id == id && it.local == local)
        else {
            return;
        };
        match data
            .saved_accounts
            .iter()
            .position(|it| it.id == me.id && it.local == local)
        {
            Some(dst) => {
                let acc = &mut data.saved_accounts[dst];
                if let Some((token, refresh)) = tokens {
                    acc.token = token;
                    acc.refresh_token = refresh;
                }
                acc.name = me.name.clone();
                acc.rks = me.rks;
                acc.avatar = me.pv_avatar.clone();
                data.saved_accounts.remove(src);
            }
            None => {
                let acc = &mut data.saved_accounts[src];
                acc.id = me.id;
                acc.name = me.name.clone();
                acc.rks = me.rks;
                acc.avatar = me.pv_avatar.clone();
            }
        }
        data.pv_checked = true;
        Self::dedupe_accounts();
    }

    /// 把「当前 me + tokens」写进已保存账号列表（切换账号用），已存在则刷新展示信息。
    ///
    /// 同一账号（id + local 都相同）只刷新展示信息，**不覆盖 token**：
    /// `me` 和 `tokens` 在切换/登录失败的瞬间可能不是同一个号的（比如登录面板提前关掉，
    /// 这里被回调一次），一旦拿当前 token 去覆盖别的账号，那个账号的凭据就永久坏了，
    /// 下次切过去必定失败。
    pub fn sync_current_account() {
        Self::dedupe_accounts();
        let data = get_data_mut();
        let (Some(me), Some((token, refresh_token))) = (data.me.clone(), data.tokens.clone()) else {
            return;
        };
        let local = data.local_account;
        if let Some(it) = data
            .saved_accounts
            .iter_mut()
            .find(|it| it.id == me.id && it.local == local)
        {
            it.name = me.name.clone();
            it.rks = me.rks;
            it.avatar = me.pv_avatar.clone();
        } else if let Some(it) = data
            .saved_accounts
            .iter_mut()
            .find(|it| it.id == me.id && it.token == token)
        {
            // 同一个号、只是 local 标错了（登录回调被打断时会出现）：就地改正，别再插一条新的
            it.local = local;
            it.name = me.name.clone();
            it.rks = me.rks;
            it.avatar = me.pv_avatar.clone();
        } else {
            data.saved_accounts.push(SavedAccount {
                id: me.id,
                name: me.name.clone(),
                rks: me.rks,
                token,
                refresh_token,
                local,
                avatar: me.pv_avatar.clone(),
            });
        }
        if let Err(err) = save_data() {
            tracing::warn!(?err, "sync_current_account: save failed");
        }
    }

    /// 把服务器上的最新资料写回账号列表（只动展示字段，不动 token）。
    fn store_me(me: &User, local: bool) {
        let data = get_data_mut();
        data.me = Some(me.clone());
        if let Some(acc) = data
            .saved_accounts
            .iter_mut()
            .find(|it| it.id == me.id && it.local == local)
        {
            acc.name = me.name.clone();
            acc.rks = me.rks;
            acc.avatar = me.pv_avatar.clone();
        }
    }

    /// 把某条记录的 `local` 标记改成 true（老存档里 PV 号被记成官方号时用）。
    ///
    /// 只动「这个 id 的那条记录」和「当前账号确实是这个 id」时的全局标记：
    /// 以前无条件写 `data.local_account = true`，会把别人的当前账号也标成 PV 号，
    /// 之后拿 PV 接口去校验官方 token，必然 invalid token → 主页直接把账号清空（要重新登录）。
    fn mark_account_local(id: i32) {
        let data = get_data_mut();
        data.pv_checked = true;
        if data.me.as_ref().is_some_and(|it| it.id == id) {
            data.local_account = true;
        }
        if data.saved_accounts.iter().any(|it| it.id == id && it.local) {
            // 已经有 PV 记录：同 id 的「官方」记录就是写错的那条，删掉
            data.saved_accounts.retain(|it| !(it.id == id && !it.local));
        } else if let Some(acc) = data.saved_accounts.iter_mut().find(|it| it.id == id) {
            acc.local = true;
        }
        Self::dedupe_accounts();
    }

    /// 切换到已保存的账号：换 token → 校验新身份 → 落盘。
    ///
    /// 官方号的 access token 可能已经过期，这时先用存档里的 refreshToken 换一对新的，
    /// 换到了就写回账号列表（"切走再切回来还得重新输密码"就是这么修掉的）；
    /// 换不到才报错，并且**不删账号**，让用户还有机会用密码重新登录。
    ///
    /// 失败必须把登录态整体回滚：否则会把「别人的 token + 原来的 me」这种半截状态
    /// 留在内存和存档里，当前账号看起来还在、实际已经掉线。
    pub async fn switch_to(id: i32, local: bool) -> Result<()> {
        let prev = {
            let data = get_data();
            (data.tokens.clone(), data.me.clone(), data.local_account, data.pv_checked)
        };
        match Self::switch_to_impl(id, local).await {
            Ok(()) => Ok(()),
            Err(err) => {
                let data = get_data_mut();
                data.tokens = prev.0;
                data.me = prev.1;
                data.local_account = prev.2;
                data.pv_checked = prev.3;
                if let Some((token, _)) = data.tokens.as_ref() {
                    let _ = set_access_token_sync(Some(token.as_str()));
                }
                let _ = save_data();
                Err(err)
            }
        }
    }

    async fn switch_to_impl(id: i32, local: bool) -> Result<()> {
        let (token, refresh_token) = {
            let data = get_data();
            // 先按 (id, local) 找；找不到再退回只按 id 找（老存档的 local 标记可能是错的）
            let acc = Self::saved_account_index(id, local)
                .or_else(|| data.saved_accounts.iter().position(|it| it.id == id))
                .and_then(|i| data.saved_accounts.get(i))
                .ok_or_else(|| anyhow!("account not found: {id}"))?;
            (acc.token.clone(), acc.refresh_token.clone())
        };
        if token.is_empty() {
            bail!("该账号没有保存登录凭据，请在「添加账号」里用邮箱密码重新登录");
        }
        set_access_token(&token).await?;
        {
            let data = get_data_mut();
            data.tokens = Some((token, refresh_token.clone()));
            data.local_account = local;
            data.pv_checked = true;
        }
        if local {
            // PV 服账号：只向 PV 服校验身份，绝不拿这个 id 去查 Phira 官方
            Self::ensure_local_client().await?;
            let me = Self::get_me_local().await?;
            if me.id != id {
                // 记录被写错了（撞号 / 登录中断）：按 token 的真实身份改正，别让用户重新输密码
                Self::rekey_account(id, local, &me);
            }
            Self::store_me(&me, true);
            save_data()?;
            crate::sync_data();
            return Ok(());
        }
        // 官方账号：先用存档里的 access token 校验，过期就用 refreshToken 续期
        let me = match Self::get_me_unchecked().await {
            Ok(me) => me,
            Err(err) => {
                let mut renewed = None;
                if !refresh_token.is_empty() {
                    if Self::login(LoginParams::RefreshToken { token: &refresh_token }).await.is_ok() {
                        renewed = Self::get_me_unchecked().await.ok();
                    }
                }
                match renewed {
                    Some(me) => me,
                    None => {
                        // 存档里的 local 标记可能是旧的（老版本没有这个字段）：
                        // 官方校验失败再探一次 PV 服，id 对得上就按 PV 号处理
                        Self::ensure_local_client().await.ok();
                        if let Ok(u) = Self::get_me_local().await {
                            if u.id == id {
                                Self::mark_account_local(id);
                                Self::store_me(&u, true);
                                save_data()?;
                                crate::sync_data();
                                return Ok(());
                            }
                        }
                        return Err(err);
                    }
                }
            }
        };
        if me.id != id {
            // token 能换出身份、只是记录里的 id 写错了：按真实身份重挂这条记录，照常切过去
            Self::rekey_account(id, local, &me);
        }
        UserManager::request(me.id);
        Self::store_me(&me, false);
        Self::dedupe_accounts();
        save_data()?;
        crate::sync_data();
        Ok(())
    }

    /// 从已保存账号列表里移除（不动当前登录态）。
    pub fn forget_account(id: i32, local: bool) {
        let data = get_data_mut();
        data.saved_accounts.retain(|it| !(it.id == id && it.local == local));
        if let Err(err) = save_data() {
            tracing::warn!(?err, "forget_account: save failed");
        }
    }

    /// 旧存档兼容：1.3.31 之前数据里没有 `local_account` 标记。
    /// 用当前 token 探一次 PV 服 `/me`，若返回的 id 与本地 `me` 一致，就判定这是 PV 服账号。
    /// 无论是哪边，探测完都记下标记，避免每次启动都多打一次请求。
    pub async fn migrate_local_account_flag() {
        if Self::dedupe_accounts() {
            let _ = save_data();
        }
        if get_data().pv_checked || get_data().me.is_none() {
            return;
        }
        // PV 服可能没开（或穿透断了）：探测加超时，别把主页卡住
        let probe = tokio::time::timeout(std::time::Duration::from_secs(4), Self::get_me_local()).await;
        if let Ok(Ok(u)) = probe {
            if get_data().me.as_ref().is_some_and(|it| it.id == u.id) {
                get_data_mut().local_account = true;
            }
        }
        get_data_mut().pv_checked = true;
        if let Err(err) = save_data() {
            tracing::warn!(?err, "migrate_local_account_flag: save failed");
        }
    }

    /// 老存档修复：`SavedAccount.local` 是后加的字段，老数据里一律是 false。
    /// 结果 PV 号被当成官方号：切过去要拿 PV token 去打官方 `/me`（必失败），
    /// 账号列表里的头像也会按这个 id 去拉官方同号的人。
    ///
    /// 这里用每条记录**自己的 token** 探一次 PV 服 `/me`，id 对得上就补上 `local` 标记。
    /// 只跑一次（`pv_accounts_checked`），PV 服没开时直接跳过。
    pub async fn migrate_saved_accounts_local() {
        if get_data().pv_accounts_checked {
            return;
        }
        let entries: Vec<(i32, String)> = get_data()
            .saved_accounts
            .iter()
            .filter(|it| !it.local && !it.token.is_empty())
            .map(|it| (it.id, it.token.clone()))
            .collect();
        let mut reached = entries.is_empty();
        for (id, token) in entries {
            let client = build_local_client_inner(Some(&token));
            let resp = tokio::time::timeout(
                std::time::Duration::from_secs(6),
                client
                    .get(format!("{}/me", crate::score_upload::UPLOAD_BASE))
                    .send(),
            )
            .await;
            let Ok(Ok(resp)) = resp else { continue };
            // 能拿到响应就说明 PV 服是通的（401 也算），可以认定这条不是 PV 号
            reached = true;
            if !resp.status().is_success() {
                continue;
            }
            let Ok(value) = resp.json::<serde_json::Value>().await else {
                continue;
            };
            if value.get("id").and_then(|it| it.as_i64()) == Some(id as i64) {
                Self::mark_account_local(id);
            }
        }
        // PV 服整条都没连上就别记标记，下次启动再试
        if reached {
            get_data_mut().pv_accounts_checked = true;
            if let Err(err) = save_data() {
                tracing::warn!(?err, "migrate_saved_accounts_local: save failed");
            }
        }
    }

    /// 获取 PV 服当前登录用户信息：GET {UPLOAD_BASE}/me（Bearer）。
    pub async fn get_me_local() -> Result<User> {
        Self::ensure_local_client().await?;
        let resp = recv_raw(Self::get_to(crate::score_upload::UPLOAD_BASE, "/me")).await?;
        let user = read_json_logged::<User>(resp, "GET /me").await?;
        // 账号牌子以 PV 服为准：登进来就同步成本地配置（主页 / 结算页都读这份）。
        // 服务端是 0 也要同步——否则换号/清牌子后本地残留的旧牌子会一直挂在主页上，
        // 和网页、服务器对不上（"为什么我还是 45"）。
        if get_data().config.challenge_rank != user.challenge_rank
            || get_data().config.challenge_color != user.challenge_color
        {
            let config = &mut get_data_mut().config;
            config.challenge_color = user.challenge_color;
            config.challenge_rank = user.challenge_rank;
            if let Err(err) = save_data() {
                tracing::warn!(?err, "get_me_local: sync challenge badge failed");
            }
        }
        Ok(user)
    }

    /// 拉取 PV 服任意玩家的公开资料：GET {UPLOAD_BASE}/user/{id}。
    ///
    /// 排行榜每行都要按 player id 画昵称和头像，官方 `/user/{id}` 查不到 PV 账号，
    /// 就算同号撞上了也是另一个人 —— 所以 PV 排名一律先问本服。
    pub async fn get_user_local(id: i32) -> Result<User> {
        Self::ensure_local_client().await?;
        let resp = recv_raw(Self::get_to(
            crate::score_upload::UPLOAD_BASE,
            format!("/user/{id}"),
        ))
        .await?;
        read_json_logged::<User>(resp, "GET /user/{id}").await
    }

    /// 上报课题牌子到 PV 服：POST {UPLOAD_BASE}/user/badge {color, rank}（Bearer）。
    pub async fn upload_challenge_badge(color: prpr::config::ChallengeModeColor, rank: u32) -> Result<()> {
        Self::ensure_local_client().await?;
        let resp = recv_raw(Self::post_to(
            crate::score_upload::UPLOAD_BASE,
            "/user/badge",
            &json!({ "color": color, "rank": rank }),
        ))
        .await?;
        let _ = read_json_logged::<serde_json::Value>(resp, "POST /user/badge").await?;
        Ok(())
    }

    /// 下载 PV 服头像原始字节：GET {UPLOAD_BASE}{path}（path 形如 /avatars/6.png?v=...）。
    pub async fn get_avatar_bytes_local(path: &str) -> Result<Vec<u8>> {
        Self::ensure_local_client().await?;
        let resp = recv_raw(Self::get_to(crate::score_upload::UPLOAD_BASE, path)).await?;
        if !resp.status().is_success() {
            bail!("failed to fetch avatar: {:?}", resp.status());
        }
        Ok(resp.bytes().await?.to_vec())
    }

    /// 上传 PV 服自定义头像：POST {UPLOAD_BASE}/user/avatar {data:<base64>}（Bearer）。
    /// 返回服务器给的相对路径（带 ?v= 时间戳，用于刷缓存）。
    pub async fn upload_avatar_local(bytes: Vec<u8>) -> Result<String> {
        Self::ensure_local_client().await?;
        let b64 = BASE64_STANDARD.encode(&bytes);
        let resp = recv_raw(Self::post_to(
            crate::score_upload::UPLOAD_BASE,
            "/user/avatar",
            &json!({ "data": b64 }),
        ))
        .await?;
        let value = read_json_logged::<serde_json::Value>(resp, "POST /user/avatar").await?;
        Ok(value
            .get("avatar")
            .and_then(|it| it.as_str())
            .unwrap_or_default()
            .to_owned())
    }

    /// 拉 PV 服发到「消息」页的公告：GET {UPLOAD_BASE}/message/list。
    /// 走官方 Message 结构，因此原生消息页直接可用。
    pub async fn fetch_local_messages(before: Option<chrono::DateTime<chrono::Utc>>) -> Result<Vec<Message>> {
        Self::ensure_local_client().await?;
        let mut req = Self::get_to(crate::score_upload::UPLOAD_BASE, "/message/list");
        if let Some(before) = before {
            req = req.query(&[("before", before)]);
        }
        Ok(recv_raw(req).await?.json().await?)
    }

    /// 主页消息按钮红点（PV 服）：GET {UPLOAD_BASE}/message/has_new?checked=<上次已读时间>。
    pub async fn has_new_local_message(checked: chrono::DateTime<chrono::Utc>) -> Result<bool> {
        Self::ensure_local_client().await?;
        #[derive(Deserialize)]
        struct Resp {
            has: bool,
        }
        let resp: Resp = recv_raw(
            Self::get_to(crate::score_upload::UPLOAD_BASE, "/message/has_new")
                .query(&[("checked", checked)]),
        )
        .await?
        .json()
        .await?;
        Ok(resp.has)
    }

    /// 改 PV 服昵称：POST {UPLOAD_BASE}/user/nick {name}（Bearer）。返回服务器确认后的昵称。
    pub async fn rename_local(name: String) -> Result<String> {
        Self::ensure_local_client().await?;
        let resp = recv_raw(Self::post_to(
            crate::score_upload::UPLOAD_BASE,
            "/user/nick",
            &json!({ "name": name }),
        ))
        .await?;
        let value = read_json_logged::<serde_json::Value>(resp, "POST /user/nick").await?;
        Ok(value
            .get("name")
            .and_then(|it| it.as_str())
            .unwrap_or_default()
            .to_owned())
    }

    /// PV服使用自签证书，先兜底开启忽略证书校验并重建 client（与上传成绩路径一致）。
    async fn ensure_local_client() -> Result<()> {
        if !get_data().accept_invalid_cert {
            get_data_mut().accept_invalid_cert = true;
            save_data()?;
            set_access_token_sync(CLIENT_TOKEN.load().as_ref().clone().as_deref())?;
        }
        Ok(())
    }

    pub async fn fetch_terms(modified: Option<&str>) -> Result<Option<(String, String)>> {
        let mut req = CLIENT.load().get(format!("{API_URL}/terms/{}.txt", client_locale()));
        if let Some(modified) = modified {
            req = req.header(header::IF_MODIFIED_SINCE, header::HeaderValue::from_str(modified)?);
        }
        let resp = req.send().await?;
        if resp.status() == StatusCode::NOT_MODIFIED {
            return Ok(None);
        }
        if !resp.status().is_success() {
            bail!("failed to fetch terms: {:?}", resp.status());
        }
        let new_modified = resp
            .headers()
            .get(header::LAST_MODIFIED)
            .and_then(|it| it.to_str().ok())
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("invalid last-modified header"))?;
        debug!("{new_modified} {modified:?}");
        if Some(new_modified.as_str()) == modified {

            return Ok(None);
        }
        let new_terms = resp.text().await?;
        Ok(Some((new_terms, new_modified)))
    }
}

#[must_use]
pub struct QueryBuilder<T> {
    queries: HashMap<Cow<'static, str>, Cow<'static, str>>,
    page: Option<u64>,
    suffix: &'static str,
    _phantom: PhantomData<T>,
}

impl<T: Object> QueryBuilder<T> {
    pub fn query(mut self, key: impl Into<Cow<'static, str>>, value: impl Into<Cow<'static, str>>) -> Self {
        self.queries.insert(key.into(), value.into());
        self
    }

    #[inline]
    pub fn order(self, order: impl Into<Cow<'static, str>>) -> Self {
        self.query("order", order)
    }

    #[inline]
    pub fn tags(self, tags: impl Into<Cow<'static, str>>) -> Self {
        self.query("tags", tags)
    }

    #[inline]
    pub fn search(self, search: impl Into<Cow<'static, str>>) -> Self {
        self.query("search", search)
    }

    #[inline]
    pub fn page_num(self, page_num: u64) -> Self {
        self.query("pageNum", page_num.to_string())
    }

    #[inline]
    pub fn suffix(mut self, suffix: &'static str) -> Self {
        self.suffix = suffix;
        self
    }

    pub fn page(mut self, page: u64) -> Self {
        self.page = Some(page);
        self
    }

    pub async fn send(mut self) -> Result<(Vec<T>, u64)> {
        self.queries.insert("page".into(), (self.page.unwrap_or(0) + 1).to_string().into());
        #[derive(Deserialize)]
        struct PagedResult<T> {
            count: u64,
            results: Vec<T>,
        }
        let res: PagedResult<T> = recv_raw(Client::get(format!("/{}{}", T::QUERY_PATH, self.suffix)).query(&self.queries))
            .await?
            .json()
            .await?;
        Ok((res.results, res.count))
    }
}
