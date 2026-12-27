use super::{File, Object};
use crate::client::Client;
use anyhow::{anyhow, Result};
use bitflags::bitflags;
use chrono::{DateTime, Utc};
use image::DynamicImage;
use macroquad::prelude::Color;
use once_cell::sync::Lazy;
use prpr::{ext::SafeTexture, task::Task};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Arc};
use std::sync::Mutex;
use tracing::warn;

bitflags! {
    #[derive(Default, Debug, Clone, Copy)]
    pub struct Permissions: i64 {
        const UPLOAD_CHART      = 0x00000001;
        const SEE_UNREVIEWED    = 0x00000002;
        const DELETE_UNSTABLE   = 0x00000004;
        const REVIEW            = 0x00000008;
        const SEE_STABLE_REQ    = 0x00000010;
        const STABILIZE_CHART   = 0x00000020;
        const EDIT_TAGS         = 0x00000040;
        const STABILIZE_JUDGE   = 0x00000080;
        const DELETE_STABLE     = 0x00000100;
        const SEE_ALL_EVENTS    = 0x00000200;
        const BAN_USER          = 0x00000400;
        const SET_RANKED        = 0x00000800;
        const SET_ALL_ROLE      = 0x00001000;
        const SET_REVIEWER      = 0x00002000;
        const SET_SUPERVISOR    = 0x00004000;
        const BAN_AVATAR        = 0x00008000;
        const REVIEW_PECJAM     = 0x00010000;
    }
}

bitflags! {
    #[derive(Default, Debug, Clone, Copy)]
    pub struct Roles: i32 {
        const ADMIN             = 0x0001;
        const REVIEWER          = 0x0002;
        const SUPERVISOR        = 0x0004;
        const HEAD_SUPERVISOR   = 0x0008;
        const HEAD_REVIEWER     = 0x0010;
        const PECJAM_REVIEWER   = 0x0020;
        const MODERATOR         = 0x0040;
    }
}

impl Roles {
    pub fn perms(&self, banned: bool) -> Permissions {
        let mut perm = Permissions::empty();
        if !banned {
            perm |= Permissions::UPLOAD_CHART;
        }
        if self.contains(Self::ADMIN) {
            perm = Permissions::all();
        }
        if self.contains(Self::REVIEWER) {
            perm |= Permissions::SEE_UNREVIEWED;
            perm |= Permissions::DELETE_UNSTABLE;
            perm |= Permissions::REVIEW;
            perm |= Permissions::EDIT_TAGS;
        }
        if self.contains(Self::HEAD_REVIEWER) {
            perm |= Permissions::BAN_USER;
            perm |= Permissions::SET_REVIEWER;
        }
        if self.contains(Self::SUPERVISOR) {
            perm |= Permissions::SEE_UNREVIEWED;
            perm |= Permissions::SEE_STABLE_REQ;
            perm |= Permissions::STABILIZE_CHART;
            perm |= Permissions::EDIT_TAGS;
        }
        if self.contains(Self::HEAD_SUPERVISOR) {
            perm |= Permissions::STABILIZE_JUDGE;
            perm |= Permissions::DELETE_STABLE;
            perm |= Permissions::SET_RANKED;
            perm |= Permissions::SET_SUPERVISOR;
        }
        if self.contains(Self::PECJAM_REVIEWER) {
            perm |= Permissions::REVIEW_PECJAM;
        }
        perm
    }
}

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct User {
    pub id: i32,
    pub name: String,
    pub email: Option<String>,
    pub hykb_uid: Option<i64>,
    pub avatar: Option<File>,
    /// PV 服自定义头像（相对路径，形如 /avatars/6.png?v=1731…）；官方账号为空
    #[serde(rename = "pvAvatar")]
    pub pv_avatar: Option<String>,
    pub badge: Option<String>,
    pub badges: Vec<String>,
    #[serde(rename = "badgeNames")]
    pub badge_names: HashMap<String, String>,
    pub language: String,
    pub bio: Option<String>,
    pub exp: i64,
    pub rks: f32,
    /// PV 服下发的课题牌子颜色（white/green/blue/red/golden/rainbow）
    #[serde(default)]
    pub challenge_color: prpr::config::ChallengeModeColor,
    /// PV 服下发的课题牌子数字（所选谱面难度合计）
    #[serde(default)]
    pub challenge_rank: u32,
    pub roles: i32,

    pub joined: DateTime<Utc>,
    pub last_login: DateTime<Utc>,
}
impl Object for User {
    const QUERY_PATH: &'static str = "user";

    fn id(&self) -> i32 {
        self.id
    }
}
impl User {
    pub fn perms(&self) -> Permissions {
        Roles::from_bits_retain(self.roles).perms(false)
    }

    pub fn has_perm(&self, perm: Permissions) -> bool {
        Roles::from_bits_retain(self.roles).perms(false).contains(perm)
    }

    pub fn name_color(&self) -> Color {
        Color::from_hex_rgb(if self.badges.iter().any(|it| it == "admin") {
            0x673ab7
        } else if self.badges.iter().any(|it| it == "sponsor") {
            0xff7043
        } else {
            0xffffff
        })
    }
}

type UserTask = Task<Result<Option<DynamicImage>>>;
type UserTaskMap = HashMap<i32, UserTask>;
type UserResult = (String, Color, Option<Option<SafeTexture>>);
type UserResultMap = HashMap<i32, UserResult>;

static TASKS: Lazy<Mutex<UserTaskMap>> = Lazy::new(Mutex::default);
static RESULTS: Lazy<Mutex<UserResultMap>> = Lazy::new(Mutex::default);
/// PV 头像缓存：原始字节（Ok/Err 各一份结论）+ 已解码纹理 + 正在下载的路径
#[derive(Default)]
struct PvState {
    bytes: HashMap<String, Result<Vec<u8>, String>>,
    inflight: std::collections::HashSet<String>,
    texs: HashMap<String, SafeTexture>,
}
static PV_STATE: Lazy<std::sync::Mutex<PvState>> = Lazy::new(|| std::sync::Mutex::new(PvState::default()));
pub struct UserManager;

impl UserManager {
    /// 缓存键要区分「哪个服」：PV 服 id=2（几把邻屿）和官方 id=2（Mivik）是两个人。
    /// 官方用 `id`，PV 用 `-id-1`，谁也不会串到谁。
    fn pv_key(id: i32) -> i32 {
        -id - 1
    }

    pub fn clear_cache(id: i32) -> Result<()> {
        for key in [id, Self::pv_key(id)] {
            TASKS.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
            RESULTS.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        }
        Ok(())
    }

    /// 官方 /user/{id}
    pub fn request(id: i32) {
        let mut tasks = TASKS.lock().unwrap_or_else(|e| e.into_inner());
        if tasks.contains_key(&id) {
            return;
        }
        tasks.insert(
            id,
            Task::new(async move {
                let user: Arc<User> = Client::load(id).await?;
                RESULTS.lock().unwrap_or_else(|e| e.into_inner()).insert(id, (user.name.clone(), user.name_color(), None));
                if let Some(avatar) = &user.avatar {
                    Ok(Some(image::load_from_memory(&avatar.fetch().await?)?))
                } else {
                    Ok(None)
                }
            }),
        );
    }

    /// PV 服 /user/{id}：昵称、自定义头像只有本服知道（官方 /user/{id} 是另一个人）。
    pub fn request_pv(id: i32) {
        let key = Self::pv_key(id);
        let mut tasks = TASKS.lock().unwrap_or_else(|e| e.into_inner());
        if tasks.contains_key(&key) {
            return;
        }
        tasks.insert(
            key,
            Task::new(async move {
                let user = Client::get_user_local(id).await?;
                let color = user.name_color();
                RESULTS.lock().unwrap_or_else(|e| e.into_inner()).insert(key, (user.name.clone(), color, None));
                match user.pv_avatar.as_deref() {
                    Some(path) if !path.is_empty() => {
                        let bytes = Client::get_avatar_bytes_local(path).await?;
                        Ok(Some(image::load_from_memory(&bytes)?))
                    }
                    _ => Ok(None),
                }
            }),
        );
    }

    pub fn name_and_color(id: i32) -> Option<(String, Color)> {
        Self::name_and_color_at(id)
    }

    pub fn name_and_color_pv(id: i32) -> Option<(String, Color)> {
        Self::name_and_color_at(Self::pv_key(id))
    }

    fn name_and_color_at(key: i32) -> Option<(String, Color)> {
        let names = RESULTS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((name, color, ..)) = names.get(&key) {
            Some((name.to_owned(), *color))
        } else {
            None
        }
    }

    pub fn get_avatar(id: i32) -> Option<Option<SafeTexture>> {
        Self::take_task(id)
    }

    pub fn opt_avatar(id: i32, tex: &SafeTexture) -> Result<Option<SafeTexture>, SafeTexture> {
        // Ok(None) 在 ui.avatar 里是「转圈加载中」；这里已经拉完了却没有图，
        // 必须落到 Err(默认头像)，否则那个白圈会一直转下去。
        match Self::get_avatar(id) {
            Some(Some(tex)) => Ok(Some(tex)),
            _ => Err(tex.clone()),
        }
    }

    pub fn opt_avatar_pv(id: i32, tex: &SafeTexture) -> Result<Option<SafeTexture>, SafeTexture> {
        match Self::get_avatar_pv(id) {
            Some(Some(tex)) => Ok(Some(tex)),
            _ => Err(tex.clone()),
        }
    }

    pub fn get_avatar_pv(id: i32) -> Option<Option<SafeTexture>> {
        Self::take_task(Self::pv_key(id))
    }

    fn take_task(key: i32) -> Option<Option<SafeTexture>> {
        let mut guard = TASKS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(task) = guard.get_mut(&key) {
            if let Some(result) = task.take() {
                match result {
                    Err(err) => {
                        warn!("Failed to fetch user info: {err:?}");
                        guard.remove(&key);
                    }
                    Ok(image) => {
                        if let Some(entry) = RESULTS.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&key) {
                            entry.2 = Some(image.map(|it| SafeTexture::from(it).with_mipmap()));
                        }
                    }
                }
            }
        } else {
            drop(guard);
        }
        RESULTS.lock().unwrap_or_else(|e| e.into_inner()).get(&key).and_then(|it| it.2.clone())
    }

    /// PV 服自定义头像：按相对路径后台下载并缓存成纹理。
    ///
    /// 返回 `Some(Ok(tex))` 表示已就绪，`Some(Err(_))` 表示这份头像拿不到（调用方用默认图兜底），
    /// `None` 表示还在下载（这一帧先画默认图）。路径本身为空时直接 `Some(Err(_))`。
    ///
    /// 这里全部用 std 互斥锁 + 独立下载线程：主页/设置页是渲染线程（同步），
    /// 结算页构造在 tokio 任务里（异步），用 `tokio::Mutex::blocking_lock` 在异步上下文里会直接 panic。
    pub fn pv_avatar(path: &str) -> Option<Result<SafeTexture>> {
        if path.is_empty() {
            return Some(Err(anyhow!("no pv avatar")));
        }
        let mut st = PV_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tex) = st.texs.get(path) {
            return Some(Ok(tex.clone()));
        }
        match st.bytes.get(path) {
            Some(Ok(bytes)) => match image::load_from_memory(bytes) {
                Ok(img) => {
                    let tex = SafeTexture::from(img).with_mipmap();
                    st.texs.insert(path.to_owned(), tex.clone());
                    Some(Ok(tex))
                }
                Err(err) => {
                    st.bytes.insert(path.to_owned(), Err(err.to_string()));
                    Some(Err(anyhow!("failed to decode pv avatar")))
                }
            },
            Some(Err(_)) => Some(Err(anyhow!("pv avatar unavailable"))),
            None => {
                if st.inflight.insert(path.to_owned()) {
                    let key = path.to_owned();
                    let _ = std::thread::Builder::new()
                        .name("pv-avatar".to_owned())
                        .spawn(move || {
                            let url = key.clone();
                            let res = std::panic::catch_unwind(|| {
                                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                                    .enable_all()
                                    .build()
                                else {
                                    return Err("runtime".to_owned());
                                };
                                rt.block_on(async move {
                                    crate::client::Client::get_avatar_bytes_local(&url)
                                        .await
                                        .map_err(|e| e.to_string())
                                })
                            })
                            .unwrap_or_else(|_| Err("panic".to_owned()));
                            let mut st = PV_STATE.lock().unwrap_or_else(|e| e.into_inner());
                            st.inflight.remove(&key);
                            st.bytes.insert(key, res);
                        });
                }
                None
            }
        }
    }

    /// 已经拿到过的 PV 头像纹理（不触发下载）。
    pub fn pv_avatar_cached(path: &str) -> Option<SafeTexture> {
        PV_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .texs
            .get(path)
            .cloned()
    }

    /// 切换账号 / 换头像后丢掉缓存，下一次绘制重新拉。
    pub fn clear_pv_avatar() {
        let mut st = PV_STATE.lock().unwrap_or_else(|e| e.into_inner());
        st.bytes.clear();
        st.texs.clear();
        // inflight 不清：正在飞的那份下载完会写进 bytes，留着也无害
    }
}
