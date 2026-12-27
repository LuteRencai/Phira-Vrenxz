//! Vxre 反作弊 —— Phira-Vrenxz 反作弊的独立进程版，ACE 式后台运行。
//!
//! 与游戏内置的 `Phira-Vrenxz/src/anticheat.rs` 共用同一套判据和同一套封禁协议，
//! 但改成「外部守护进程」形态：无控制台窗口、常驻后台、通知区一个原生托盘图标，
//! 附着到目标游戏进程做跨进程检测。命中后：
//!
//! 1. 在游戏数据目录写 `vxre_anticheat_hit.txt` 与 `ban_state.json`（本地立刻锁死，
//!    下次启动就算连不上服务器也进不去）；
//! 2. 结束游戏进程（进程内已经没有检测线程，必须由外部来止）；
//! 3. 把机器码 + 证据签名后 `POST {服务器}/device/report`，服务器侧永久封禁。
//!
//! 用法见同目录 `README.md`。想在自己机器上调试时设 `PHIRA_NO_ANTICHEAT=1`。

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "windows")]
mod ban;
#[cfg(target_os = "windows")]
mod probe;
#[cfg(target_os = "windows")]
mod report;
#[cfg(target_os = "windows")]
mod tray;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// 上报给服务器时使用的版本标识。必须与游戏内 `APP_VERSION`（`lib.rs`）一致，
/// 后台看板才会把外部反作弊的上报算到同一个版本线上。
const APP_VERSION: &str = "1.3.32Pro";

/// 命中后统一写入的封禁原因。必须与游戏 `anticheat::REASON` **逐字相同**，
/// 游戏读到这份 ban_state.json 时才会把它识别成「本地作弊锁」，
/// 而不是一条可以被服务器「未封禁」响应冲掉的普通封禁。
const REASON: &str = "使用作弊工具修改内存";

/// 日志文件（先落在 exe 旁边，定位到游戏数据目录后切过去）
static LOG_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);

/// 解析出来的游戏数据目录（`<游戏根>/data`），命中时写封禁缓存用
static DATA_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// 托盘线程句柄（退出时 join 一下，保证图标被摘掉）
#[cfg(target_os = "windows")]
static TRAY_THREAD: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

/// 是否请求退出（托盘菜单「退出」/ 主循环收工）
static EXIT_REQUESTED: AtomicBool = AtomicBool::new(false);

/// 是否分配了控制台（没有控制台时日志只进文件）
static CONSOLE_ATTACHED: AtomicBool = AtomicBool::new(false);

struct Ctx {
    /// 要守护的进程名（不含 .exe，大小写不敏感）
    target_names: Vec<String>,
    /// `--launch` 时由自己拉起的游戏路径
    launch: Option<String>,
    /// 原样转发给游戏的参数
    game_args: Vec<String>,
    /// `--data-dir` 手动指定数据目录
    data_dir: Option<PathBuf>,
    dryrun: bool,
    once: bool,
    verbose: bool,
    no_tray: bool,
    /// 拉起的那局游戏退出后自己也退出（默认常驻后台等下一局）
    exit_with_game: bool,
    /// 强制分配控制台（调试用）
    console: bool,
    no_hwbp: bool,
    keep_embedded: bool,
    interval: Duration,
}

impl Default for Ctx {
    fn default() -> Self {
        Self {
            target_names: vec![
                "Phira-Vrenxz-main".to_owned(),
                "Phira-Vrenxz".to_owned(),
                "phira".to_owned(),
            ],
            launch: None,
            game_args: Vec::new(),
            data_dir: None,
            dryrun: false,
            once: false,
            verbose: false,
            no_tray: false,
            exit_with_game: false,
            console: false,
            no_hwbp: false,
            keep_embedded: false,
            interval: Duration::from_millis(500),
        }
    }
}

fn main() {
    #[cfg(target_os = "windows")]
    {
        real_main();
    }
    #[cfg(not(target_os = "windows"))]
    {
        eprintln!("Vxre反作弊 目前只提供 Windows 版，其它平台仍由服务器侧判定。");
    }
}

// ---------------------------------------------------------------------------
// 日志 / 控制台
// ---------------------------------------------------------------------------
fn timestamp() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

fn log(msg: &str) {
    if CONSOLE_ATTACHED.load(Ordering::Relaxed) {
        eprintln!("[{}] {msg}", timestamp());
    }
    let path = LOG_PATH.lock().ok().and_then(|g| g.clone());
    if let Some(path) = path {
        use std::io::Write as _;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(f, "[{}] {msg}", timestamp());
        }
    }
}

fn set_log_path(path: PathBuf) {
    if let Ok(mut g) = LOG_PATH.lock() {
        *g = Some(path);
    }
}

fn data_dir() -> Option<PathBuf> {
    DATA_DIR.lock().ok().and_then(|g| g.clone())
}

/// exe 所在目录（退路：数据目录还没定位时日志落这里）
fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
}

/// 往游戏数据目录追加一行记录（没定位到目录时静默跳过）
fn append_data_file(name: &str, text: &str) {
    let Some(dir) = data_dir() else { return };
    use std::io::Write as _;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(name))
    {
        let _ = writeln!(f, "[{}] {text}", timestamp());
    }
}

fn request_exit() {
    EXIT_REQUESTED.store(true, Ordering::SeqCst);
}

fn exit_requested() -> bool {
    EXIT_REQUESTED.load(Ordering::SeqCst)
}

fn tray_tip() -> String {
    "Vxre反作弊 · 守护中".to_owned()
}

fn open_log_file() {
    let path = LOG_PATH
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .or_else(|| exe_dir().map(|d| d.join("vxre_anticheat.log")));
    let Some(path) = path else { return };
    if !path.exists() {
        use std::io::Write as _;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(f, "[{}] 日志已打开", timestamp());
        }
    }
    #[cfg(target_os = "windows")]
    tray::shell_open(&path);
}

fn open_data_dir() {
    let dir = data_dir().or_else(exe_dir);
    if let Some(dir) = dir {
        #[cfg(target_os = "windows")]
        tray::shell_open(&dir);
    }
}

// ---------------------------------------------------------------------------
// 命令行
// ---------------------------------------------------------------------------
fn parse_args() -> Ctx {
    let mut ctx = Ctx::default();
    let mut it = std::env::args().skip(1);
    let mut game_args: Vec<String> = Vec::new();

    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                ctx.console = true;
                print_help();
                std::process::exit(0);
            }
            "--launch" => ctx.launch = it.next(),
            "--target" => {
                if let Some(v) = it.next() {
                    let names: Vec<String> = v
                        .split(',')
                        .map(|s| s.trim().trim_end_matches(".exe").trim_end_matches(".EXE"))
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_owned())
                        .collect();
                    if !names.is_empty() {
                        ctx.target_names = names;
                    }
                }
            }
            "--data-dir" => ctx.data_dir = it.next().map(PathBuf::from),
            "--interval" => {
                if let Some(v) = it.next() {
                    if let Ok(ms) = v.parse::<u64>() {
                        ctx.interval = Duration::from_millis(ms.max(100));
                    }
                }
            }
            "--dry-run" => ctx.dryrun = true,
            "--once" => {
                ctx.once = true;
                ctx.console = true;
            }
            "--verbose" | "-v" => ctx.verbose = true,
            "--console" => ctx.console = true,
            "--no-tray" => ctx.no_tray = true,
            "--exit-with-game" => ctx.exit_with_game = true,
            "--no-hwbp" => ctx.no_hwbp = true,
            "--keep-embedded" => ctx.keep_embedded = true,
            // 兼容旧写法：本来就是无控制台后台运行
            "--silent" => {}
            "--" => {
                game_args.extend(it);
                break;
            }
            other => {
                // 第一个 .exe 位置参数当作游戏路径，其余原样转给游戏
                if ctx.launch.is_none() && other.to_ascii_lowercase().ends_with(".exe") {
                    ctx.launch = Some(other.to_owned());
                } else {
                    game_args.push(other.to_owned());
                }
            }
        }
    }

    ctx.game_args = game_args;
    ctx
}

fn print_help() {
    eprintln!(
        "Vxre反作弊 —— Phira-Vrenxz 反作弊独立进程版（后台常驻）

用法:
  Vxre反作弊.exe [选项] [游戏路径 [游戏参数...]]

后台 / 托盘:
  （默认）无控制台窗口，通知区一个图标，游戏退出后仍常驻，等下一局自动继续守护
  --no-tray         不要托盘图标，纯后台静默运行
  --exit-with-game  拉起的那局游戏退出后自己一起退出

守护:
  --launch <exe>    启动并守护指定的游戏（等价于把 exe 放在第一个位置参数）
  --target <名字>   要守护的进程名，可用逗号分隔多个
                    默认 Phira-Vrenxz-main,Phira-Vrenxz,phira
  --data-dir <dir>  手动指定游戏数据目录（默认从游戏 exe 向上探测 data）
  --interval <ms>   主循环间隔，默认 500

调试:
  --console         分配控制台看实时输出
  --once            只扫一轮并打印结果，不进守护循环（自动分配控制台）
  --dry-run         只记日志不封禁不上报（真机验证判据用）
  --verbose         每 10 秒打印一次心跳
  --no-hwbp         跳过硬件断点检测（该检测会短暂挂起游戏线程）
  --keep-embedded   启动游戏时不设置 PHIRA_NO_ANTICHEAT（默认会设置，避免进程内反作弊双跑）

环境变量:
  PHIRA_NO_ANTICHEAT=1     关闭本进程（开发者调试）
  PHIRA_ANTICHEAT_DRYRUN=1 干跑模式
  PHIRA_ANTICHEAT_FORCE=1  附着后立刻触发一次命中（验证封禁链路）
  PHIRA_BAN_SERVER=<url>   临时覆盖封禁服务器地址"
    );
}

fn wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

#[cfg(target_os = "windows")]
fn alloc_console() {
    use windows_sys::Win32::System::Console::{AllocConsole, SetConsoleTitleW};
    unsafe {
        AllocConsole();
    }
    CONSOLE_ATTACHED.store(true, Ordering::Relaxed);
    let title = wide("Vxre反作弊 控制台");
    unsafe {
        SetConsoleTitleW(title.as_ptr());
    }
}

/// 单实例：已经有 Vxre反作弊 在后台就退出，避免托盘图标叠一堆
#[cfg(target_os = "windows")]
fn single_instance() -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    let name = wide("Local\\VxreAntiCheat-v1");
    unsafe {
        // 句柄故意不关：进程活着期间互斥体一直有效
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if handle.is_null() {
            return true;
        }
        GetLastError() != ERROR_ALREADY_EXISTS
    }
}

// ---------------------------------------------------------------------------
// Windows 主流程
// ---------------------------------------------------------------------------
#[cfg(target_os = "windows")]
fn real_main() {
    let ctx = parse_args();
    if ctx.console {
        alloc_console();
    }
    // 日志先落在 exe 旁边，定位到游戏 data 后再切过去
    if let Some(dir) = exe_dir() {
        set_log_path(dir.join("vxre_anticheat.log"));
    }

    if std::env::var_os("PHIRA_NO_ANTICHEAT").is_some() {
        log("检测到 PHIRA_NO_ANTICHEAT，反作弊不启动");
        return;
    }

    log(&format!(
        "Vxre 反作弊（独立进程版）启动，守护目标: {}",
        ctx.target_names.join(" / ")
    ));

    if ctx.once {
        once_scan(&ctx);
        return;
    }

    if !single_instance() {
        log("已有 Vxre反作弊 实例在后台守护，本次实例退出");
        if ctx.launch.is_some() {
            // 游戏还是得起来，交给后台那个实例接手
            let _ = spawn_game(&ctx);
            // 等后台实例把游戏接上再走
            std::thread::sleep(Duration::from_secs(2));
        }
        return;
    }

    if ctx.dryrun {
        log("干跑模式：命中只记日志，不封禁、不上报");
    }

    if !ctx.no_tray {
        let tip = tray_tip();
        let handle = std::thread::Builder::new()
            .name("vxre-tray".to_owned())
            .spawn(move || tray::run(tip))
            .ok();
        if let Ok(mut g) = TRAY_THREAD.lock() {
            *g = handle;
        }
    }

    let mut spawned = false;
    loop {
        if exit_requested() {
            log("收到退出请求，结束守护");
            tray_shutdown();
            return;
        }

        let Some(pid) = find_target(&ctx, &mut spawned) else {
            std::thread::sleep(Duration::from_millis(300));
            continue;
        };
        let Some(target) = probe::attach(pid) else {
            log(&format!("附着进程失败 pid={pid}（可能需要管理员权限），1 秒后重试"));
            std::thread::sleep(Duration::from_secs(1));
            continue;
        };

        let data = resolve_data_dir(&ctx, &target);
        log(&format!(
            "已附着 {}（pid={pid}），开始检测{}",
            target.exe_path(),
            if data.is_some() {
                ""
            } else {
                "（未定位 data 目录，命中后只能结束进程）"
            }
        ));

        // 启动阶段先让加载期的正常内存活动平静下来，再取代码段基线
        std::thread::sleep(Duration::from_secs(3));
        if exit_requested() {
            tray_shutdown();
            return;
        }
        if !target.alive() {
            log("目标进程在基线建立前退出，重新等待");
            if ctx.exit_with_game && spawned {
                tray_shutdown();
                return;
            }
            continue;
        }
        let baseline = target.text_digest();

        if std::env::var_os("PHIRA_ANTICHEAT_FORCE").is_some() {
            log("PHIRA_ANTICHEAT_FORCE：强制触发一次命中");
            let _ = hit(&ctx, &target, "test", "自测触发反作弊");
            tray_shutdown();
            std::process::exit(1);
        }

        match monitor(&ctx, &target, baseline) {
            Outcome::Hit => {
                tray_shutdown();
                std::process::exit(1)
            }
            Outcome::Gone => {
                log("目标进程已退出");
                if ctx.exit_with_game && spawned {
                    // AC 自己拉起的那局结束，按老规矩一起收工
                    tray_shutdown();
                    return;
                }
                // 默认常驻后台：游戏关了也不退，等下一局
                std::thread::sleep(Duration::from_millis(300));
            }
            Outcome::Exit => {
                tray_shutdown();
                return;
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn tray_shutdown() {
    request_exit();
    let handle = TRAY_THREAD.lock().ok().and_then(|mut g| g.take());
    if let Some(h) = handle {
        let _ = h.join();
    }
}

/// 拉起游戏：默认给子进程设 PHIRA_NO_ANTICHEAT，避免和进程内反作弊双跑
#[cfg(target_os = "windows")]
fn spawn_game(ctx: &Ctx) -> Option<u32> {
    let exe = ctx.launch.as_ref()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(&ctx.game_args);
    if !ctx.keep_embedded {
        cmd.env("PHIRA_NO_ANTICHEAT", "1");
    }
    match cmd.spawn() {
        Ok(child) => {
            let pid = child.id();
            // Child 句柄在这里丢掉，游戏进程继续独立运行
            drop(child);
            log(&format!("已启动游戏 {exe}（pid={pid}）"));
            Some(pid)
        }
        Err(err) => {
            log(&format!("启动游戏失败: {err:?}"));
            None
        }
    }
}

#[cfg(target_os = "windows")]
fn find_target(ctx: &Ctx, spawned: &mut bool) -> Option<u32> {
    if !*spawned {
        if ctx.launch.is_some() {
            *spawned = true;
            if let Some(pid) = spawn_game(ctx) {
                std::thread::sleep(Duration::from_millis(1500));
                return Some(pid);
            }
            // 启动失败就别再空等一个不存在的进程
            tray_shutdown();
            std::process::exit(1);
        }
    }
    probe::find_process(&ctx.target_names)
}

/// 定位游戏数据目录（`<游戏根>/data`）。
///
/// 游戏自己的 `dir::root()` 是从 cwd / exe 目录往上探测「含 charts 的 data」，
/// 但外部进程拿不到目标的 cwd，所以从游戏 exe 所在目录向上最多 5 级找，
/// 并用 data.json / charts / 已有 ban_state.json 判断是不是真的游戏数据目录。
#[cfg(target_os = "windows")]
fn resolve_data_dir(ctx: &Ctx, target: &probe::Target) -> Option<PathBuf> {
    if let Some(d) = data_dir() {
        return Some(d);
    }
    let mut found: Option<PathBuf> = None;

    if let Some(d) = &ctx.data_dir {
        if d.is_dir() {
            found = Some(d.clone());
        } else {
            log(&format!("--data-dir 指定的目录不存在: {}", d.display()));
        }
    }
    if found.is_none() {
        let dir = PathBuf::from(target.exe_dir());
        for anc in dir.ancestors().take(5) {
            let cand = anc.join("data");
            if looks_like_data_dir(&cand) {
                found = Some(cand);
                break;
            }
        }
    }
    if let Some(d) = &found {
        set_log_path(d.join("vxre_anticheat.log"));
    }
    if let Ok(mut g) = DATA_DIR.lock() {
        *g = found.clone();
    }
    found
}

fn looks_like_data_dir(p: &Path) -> bool {
    p.is_dir()
        && (p.join("data.json").is_file()
            || p.join("charts").is_dir()
            || p.join("ban_state.json").is_file())
}

#[cfg(target_os = "windows")]
enum Outcome {
    Hit,
    Gone,
    Exit,
}

/// 主检测循环。节奏沿用进程内版：
/// 0.5s 调试器 / 2s 代码段 / 10s 硬件断点 / 5s 工具进程 / 20s 模块表
#[cfg(target_os = "windows")]
fn monitor(ctx: &Ctx, target: &probe::Target, baseline: Option<u64>) -> Outcome {
    let mut module_cache: std::collections::HashMap<String, Option<String>> =
        std::collections::HashMap::new();
    let mut mismatches = 0u32;
    let mut tick: u64 = 0;

    loop {
        if exit_requested() {
            return Outcome::Exit;
        }
        if !target.alive() {
            return Outcome::Gone;
        }

        if probe::guard("debugger", || probe::debugger_attached(target)).unwrap_or(false) {
            if hit(ctx, target, "debugger", "检测到调试器附加") {
                return Outcome::Hit;
            }
        }

        if tick % 4 == 0 {
            if let Some(what) =
                probe::guard("text_writable", || probe::text_writable(target)).flatten()
            {
                if hit(ctx, target, "code", &what) {
                    return Outcome::Hit;
                }
            }
            if let (Some(before), Some(now)) = (
                baseline,
                probe::guard("text_digest", || target.text_digest()).flatten(),
            ) {
                if before != now {
                    // 连续两次不一致才判，避免扫描期抖动误报
                    mismatches += 1;
                    if mismatches >= 2 && hit(ctx, target, "code", "可执行代码段被修改") {
                        return Outcome::Hit;
                    }
                } else {
                    mismatches = 0;
                }
            }
        }

        if !ctx.no_hwbp && tick % 20 == 0 {
            if let Some(what) =
                probe::guard("hwbp", || probe::hardware_breakpoints(target)).flatten()
            {
                if hit(ctx, target, "hwbp", &what) {
                    return Outcome::Hit;
                }
            }
        }

        if tick % 10 == 0 {
            if let Some(what) = probe::guard("tool", || probe::cheat_tool_process(target)).flatten()
            {
                if hit(ctx, target, "tool", &what) {
                    return Outcome::Hit;
                }
            }
        }

        if tick % 40 == 0 {
            if let Some(what) =
                probe::guard("module", || probe::suspicious_module_cached(target, &mut module_cache))
                    .flatten()
            {
                if hit(ctx, target, "module", &what) {
                    return Outcome::Hit;
                }
            }
        }

        if ctx.verbose && tick % 20 == 0 {
            log(&format!(
                "心跳 tick={tick} 模块缓存={} 代码段指纹={:x}",
                module_cache.len(),
                target.text_digest().unwrap_or(0)
            ));
        }

        tick += 1;
        std::thread::sleep(ctx.interval);
    }
}

/// 命中处理。返回 true 表示调用方应停止检测（干跑时返回 false，继续观察）。
#[cfg(target_os = "windows")]
fn hit(ctx: &Ctx, target: &probe::Target, kind: &str, detail: &str) -> bool {
    let text = format!("{kind}: {detail}");

    if ctx.dryrun || std::env::var_os("PHIRA_ANTICHEAT_DRYRUN").is_some() {
        log(&format!("[dry-run] 命中 -> {text}"));
        append_data_file("anticheat_dryrun.txt", &text);
        return false;
    }

    log(&format!("反作弊命中 -> {text}"));
    append_data_file("vxre_anticheat_hit.txt", &text);

    // 1) 本地立刻锁死：写游戏认的 ban_state.json（离线也有效）
    match data_dir() {
        Some(dir) => {
            if ban::write_ban_cache(&dir, REASON) {
                log(&format!(
                    "已写入本地封禁缓存: {}",
                    dir.join("ban_state.json").display()
                ));
            } else {
                log("写本地封禁缓存失败（目录不可写？）");
            }
        }
        None => log("未定位游戏 data 目录，跳过本地封禁缓存"),
    }

    // 2) 结束游戏进程
    probe::terminate(target);
    log(&format!("已结束游戏进程 pid={}", target.pid()));

    // 3) 上报服务器（同一套签名协议，服务器侧永久封禁这台机器）
    match report::report(&text, data_dir().as_deref()) {
        Ok(()) => log("作弊证据已上报服务器，服务器侧将永久封禁这台机器"),
        Err(err) => log(&format!("上报服务器失败（{err}），本地锁仍然生效")),
    }

    true
}

/// `--once`：单轮扫描并打印每项判据结果，不封禁不上报
#[cfg(target_os = "windows")]
fn once_scan(ctx: &Ctx) {
    let Some(pid) = probe::find_process(&ctx.target_names) else {
        log(&format!("没找到目标进程（{}）", ctx.target_names.join(" / ")));
        return;
    };
    let Some(target) = probe::attach(pid) else {
        log(&format!("附着 pid={pid} 失败，试试用管理员权限运行"));
        return;
    };
    let _ = resolve_data_dir(ctx, &target);

    log(&format!(
        "目标: {}（pid={pid}）数据目录: {}",
        target.exe_path(),
        data_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_else(|| "<未找到>".to_owned())
    ));
    log(&format!("调试器附加 = {}", probe::debugger_attached(&target)));
    log(&format!("代码段可写 = {:?}", probe::text_writable(&target)));
    log(&format!("代码段指纹 = {:?}", target.text_digest()));
    if ctx.no_hwbp {
        log("硬件断点 = <已跳过>");
    } else {
        log(&format!(
            "硬件断点 = {:?}",
            probe::hardware_breakpoints(&target)
        ));
    }
    log(&format!(
        "可疑模块 = {:?}",
        probe::suspicious_module_cached(&target, &mut std::collections::HashMap::new())
    ));
    log(&format!(
        "内存修改工具 = {:?}",
        probe::cheat_tool_process(&target)
    ));
}
