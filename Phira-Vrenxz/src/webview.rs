//! 内置浏览器：小游戏里的网页玩法（例如 phiguess）直接开在游戏窗口里。
//!
//! 桌面端用系统自带的 WebView2（Windows 10/11 一般都有），作为**子窗口嵌进游戏
//! 主窗口**盖住整个客户区；网页数据写在 `<数据目录>/webview/<名字>` 下，所以
//! cookie / localStorage 会跨启动保留（下次进来还是同一个账号/进度）。
//!
//! 退出方式：网页左上角注入的「← 返回小游戏」按钮，或者按 Esc。
//! 点击只会把关闭标记置位，真正销毁由游戏主循环下一帧做，避免在 WebView 回调里
//! 把 WebView 自己 drop 掉。

use std::sync::atomic::{AtomicBool, Ordering};

static CLOSE_REQUESTED: AtomicBool = AtomicBool::new(false);

/// 关掉网页时的请求标记（只置位，不在这里销毁）
pub fn take_close_request() -> bool {
    CLOSE_REQUESTED.swap(false, Ordering::SeqCst)
}

/// 网页左上角的返回按钮 + Esc 关闭。ES5 写法，老内核也能跑。
///
/// 关闭通道走两层：手机上用 Java 注入的 `pzBridge`（@JavascriptInterface），
/// 桌面上用 wry 的 `window.ipc`。
const CHROME_JS: &str = r#"
(function () {
  function pzClose() {
    try {
      if (window.pzBridge && window.pzBridge.postMessage) {
        window.pzBridge.postMessage('close');
        return;
      }
      if (window.ipc && window.ipc.postMessage) {
        window.ipc.postMessage('close');
      }
    } catch (e) {}
  }
  function addExit() {
    if (!document.body) { setTimeout(addExit, 60); return; }
    if (document.getElementById('pz-exit-btn')) return;
    var b = document.createElement('div');
    b.id = 'pz-exit-btn';
    b.textContent = '\u2190 \u8fd4\u56de\u5c0f\u6e38\u620f';
    b.style.cssText = 'position:fixed;left:14px;top:12px;z-index:2147483647;' +
      'padding:8px 14px;border-radius:999px;background:rgba(12,14,18,.84);' +
      'color:#fff;font:600 13px/1 "Microsoft YaHei",system-ui,sans-serif;' +
      'letter-spacing:.02em;cursor:pointer;border:1px solid rgba(255,255,255,.22);' +
      'box-shadow:0 4px 16px rgba(0,0,0,.45);user-select:none;-webkit-user-select:none;';
    b.onclick = pzClose;
    document.body.appendChild(b);
  }
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', addExit);
  } else {
    addExit();
  }
  // 页面跳转后 body 会重建，MutationObserver 兜一层
  document.addEventListener('DOMContentLoaded', function () {
    var mo = new MutationObserver(function () {
      if (!document.getElementById('pz-exit-btn') && document.body) addExit();
    });
    mo.observe(document.body, { childList: true });
  });
  window.addEventListener('keydown', function (e) {
    if (e.key === 'Escape') pzClose();
  });
})();
"#;

#[cfg(target_os = "windows")]
mod imp {
    use super::{take_close_request, CLOSE_REQUESTED, CHROME_JS};
    use anyhow::{anyhow, Context, Result};
    use raw_window_handle::{
        HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
    };
    use std::{
        cell::RefCell,
        num::NonZeroIsize,
        path::{Path, PathBuf},
        sync::atomic::Ordering,
    };
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, BOOL},
        System::Threading::GetCurrentProcessId,
        UI::WindowsAndMessaging::{
            EnumWindows, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect,
            GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible, SetWindowLongPtrW,
            SetWindowPos, GWL_STYLE, SM_CXSCREEN, SM_CYSCREEN, SWP_FRAMECHANGED, SWP_SHOWWINDOW,
            WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_POPUP, WS_VISIBLE,
        },
    };

    /// 全屏改成「无边框窗口化」：普通窗口铺满屏幕，而不是独占式全屏。
    /// 独占全屏时 WebView2 子窗口和 GL 表面会互相盖（网页不显示 / 花屏），
    /// 无边框窗口化就是普通窗口，子窗口能正常叠在上面。
    static SAVED_WINDOW: std::sync::Mutex<Option<(isize, [i32; 4])>> = std::sync::Mutex::new(None);

    pub fn set_borderless_fullscreen(on: bool) -> bool {
        let hwnd = match find_game_window() {
            Ok(hwnd) => hwnd as HWND,
            Err(_) => return false,
        };
        let mut saved = match SAVED_WINDOW.lock() {
            Ok(saved) => saved,
            Err(_) => return false,
        };
        unsafe {
            if on {
                if saved.is_some() {
                    return true;
                }
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
                let mut rect: windows_sys::Win32::Foundation::RECT = std::mem::zeroed();
                GetWindowRect(hwnd, &mut rect);
                *saved = Some((
                    style,
                    [rect.left, rect.top, rect.right, rect.bottom],
                ));
                let new_style = (WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS) as isize;
                SetWindowLongPtrW(hwnd, GWL_STYLE, new_style);
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    0,
                    0,
                    GetSystemMetrics(SM_CXSCREEN),
                    GetSystemMetrics(SM_CYSCREEN),
                    SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                );
            } else {
                let Some((style, [l, t, r, b])) = saved.take() else {
                    return true;
                };
                SetWindowLongPtrW(hwnd, GWL_STYLE, style);
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    l,
                    t,
                    r - l,
                    b - t,
                    SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                );
            }
        }
        true
    }

    /// 先建 WebView 再建 WebContext 的字段顺序：drop 时 WebView 先走
    struct Browser {
        webview: wry::WebView,
        context: wry::WebContext,
    }

    thread_local! {
        static BROWSER: RefCell<Option<Browser>> = const { RefCell::new(None) };
    }

    /// 只带一个 HWND 的 window handle，给 wry 用
    struct HwndHandle(isize);

    impl HasWindowHandle for HwndHandle {
        fn window_handle(&self) -> std::result::Result<WindowHandle<'_>, HandleError> {
            let nz = NonZeroIsize::new(self.0).ok_or(HandleError::Unavailable)?;
            Ok(unsafe {
                WindowHandle::borrow_raw(RawWindowHandle::Win32(Win32WindowHandle::new(nz)))
            })
        }
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let out = &mut *(lparam as *mut isize);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == GetCurrentProcessId() && IsWindowVisible(hwnd) != 0 {
            if GetWindowTextLengthW(hwnd) > 0 {
                *out = hwnd as isize;
                return 0; // 找到就停
            }
        }
        1
    }

    /// 找本进程的主窗口（游戏窗口）
    fn find_game_window() -> Result<isize> {
        // 启动时缓存的主窗口句柄最可靠：EnumWindows 可能先枚举到其它带标题的
        // 顶层窗口（如输入法/辅助窗口），改错窗口就会表现成「开了全屏=没开」。
        let cached = crate::MAIN_HWND.load(Ordering::Relaxed);
        if cached != 0 {
            return Ok(cached);
        }
        let mut found: isize = 0;
        unsafe {
            EnumWindows(Some(enum_proc), &mut found as *mut isize as LPARAM);
        }
        if found == 0 {
            return Err(anyhow!("找不到游戏窗口"));
        }
        Ok(found)
    }

    fn data_dir(name: &str) -> PathBuf {
        let root = crate::dir::root().unwrap_or_else(|_| "data".to_owned());
        Path::new(&root).join("webview").join(name)
    }

    pub fn open(url: &str, name: &str) -> Result<()> {
        close();
        let hwnd = find_game_window()?;
        let dir = data_dir(name);
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("create webview data dir {}", dir.display()))?;

        let mut ctx = wry::WebContext::new(Some(dir));
        let built = wry::WebViewBuilder::new_with_web_context(&mut ctx)
            .with_url(url)
            .with_background_color((16, 18, 22, 255))
            .with_devtools(false)
            .with_clipboard(true)
            .with_initialization_script(CHROME_JS)
            .with_ipc_handler(move |_req| {
                CLOSE_REQUESTED.store(true, Ordering::SeqCst);
            })
            .build(&HwndHandle(hwnd));

        match built {
            Ok(webview) => {
                BROWSER.with(|b| {
                    *b.borrow_mut() = Some(Browser {
                        webview,
                        context: ctx,
                    })
                });
                Ok(())
            }
            Err(err) => {
                // WebView2 不可用（老系统没装运行时）就退回系统浏览器，至少能玩
                fallback_external(url);
                Err(err.into())
            }
        }
    }

    fn fallback_external(url: &str) {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn();
    }

    pub fn close() {
        BROWSER.with(|b| {
            if let Some(mut browser) = b.borrow_mut().take() {
                // 先隐藏再销毁，避免闪一下
                let _ = browser.webview.set_visible(false);
                drop(browser.webview);
                drop(browser.context);
            }
        });
        CLOSE_REQUESTED.store(false, Ordering::SeqCst);
    }

    pub fn is_open() -> bool {
        BROWSER.with(|b| b.borrow().is_some())
    }

    /// 让主循环处理关闭请求（网页上的返回按钮 / Esc）
    pub fn poll_close() {
        if take_close_request() {
            close();
        }
    }
}

#[cfg(target_os = "android")]
mod imp {
    use super::{take_close_request, CHROME_JS, CLOSE_REQUESTED};
    use anyhow::{anyhow, Result};
    use jni::{
        jni_sig, jni_str,
        objects::{JObject, JValue},
        JavaVM,
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    /// 网页是否盖在游戏上面。主循环每帧都会问，跨 JNI 一次太贵，所以缓存。
    static WEB_OPEN: AtomicBool = AtomicBool::new(false);

    fn with_activity<F>(f: F) -> Result<()>
    where
        F: FnOnce(&mut jni::Env, &JObject) -> Result<()>,
    {
        let ctx = ndk_context::android_context();
        if ctx.vm().is_null() {
            return Err(anyhow!("JVM 未就绪"));
        }
        let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) };
        let activity_ptr = ctx.context() as jni::sys::jobject;
        vm.attach_current_thread(|env| -> Result<()> {
            let activity = unsafe { JObject::from_raw(env, activity_ptr) };
            f(env, &activity)
        })
    }

    pub fn open(url: &str, _name: &str) -> Result<()> {
        let url = url.to_owned();
        let res = with_activity(move |env, activity| {
            let u = env.new_string(url.as_str())?;
            let js = env.new_string(CHROME_JS)?;
            env.call_method(
                activity,
                jni_str!("showWeb"),
                jni_sig!("(Ljava/lang/String;Ljava/lang/String;)V"),
                &[JValue::Object(&u), JValue::Object(&js)],
            )?;
            Ok(())
        });
        if res.is_ok() {
            CLOSE_REQUESTED.store(false, Ordering::SeqCst);
            WEB_OPEN.store(true, Ordering::SeqCst);
        }
        res
    }

    pub fn close() {
        let _ = with_activity(|env, activity| {
            env.call_method(activity, jni_str!("hideWeb"), jni_sig!("()V"), &[])?;
            Ok(())
        });
        WEB_OPEN.store(false, Ordering::SeqCst);
        CLOSE_REQUESTED.store(false, Ordering::SeqCst);
    }

    /// 网页是不是还盖在上面。每帧都会被主循环问，所以读的是本地缓存，
    /// 真正的状态在 `poll_close`（0.2s 一次）里和 Java 侧对一次。
    pub fn is_open() -> bool {
        WEB_OPEN.load(Ordering::SeqCst)
    }

    pub fn poll_close() {
        if take_close_request() {
            close();
            return;
        }
        // 用户按系统返回键关网页时 Java 侧会直接隐藏，这里同步回来
        if WEB_OPEN.load(Ordering::SeqCst) {
            let flag = std::cell::Cell::new(true);
            let _ = with_activity(|env, activity| {
                let r = env.call_method(activity, jni_str!("isWebShowing"), jni_sig!("()Z"), &[])?;
                if let Ok(b) = r.z() {
                    flag.set(b);
                }
                Ok(())
            });
            WEB_OPEN.store(flag.get(), Ordering::SeqCst);
        }
    }
}

#[cfg(target_os = "ios")]
mod imp {
    //! iOS 用系统的 WKWebView 盖在 miniquad 的窗口上。
    //!
    //! 数据持久化是 WKWebView 自带行为：默认 `WKWebsiteDataStore` 就把 Local Storage /
    //! Cookie 写在应用沙盒里，进程重启仍是同一份。
    //!
    //! 关闭通道和安卓 / 桌面一致：注入的「← 返回小游戏」按钮调
    //! `window.pzBridge.postMessage("close")`，iOS 这边走 `WKScriptMessageHandler`。

    use super::{take_close_request, CHROME_JS, CLOSE_REQUESTED};
    use anyhow::{anyhow, Result};
    use objc2::{
        define_class, msg_send, rc::Retained, runtime::AnyClass, runtime::AnyObject,
        runtime::ProtocolObject, MainThreadMarker, MainThreadOnly,
    };
    use objc2_foundation::{NSObject, NSObjectProtocol, NSString, NSURL, NSURLRequest};
    use objc2_ui_kit::{UIApplication, UIViewAutoresizing, UIWindow, UIWindowScene};
    use objc2_web_kit::{
        WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKUserScript,
        WKUserScriptInjectionTime, WKWebViewConfiguration, WKWebsiteDataStore,
    };
    use std::cell::RefCell;
    use std::sync::atomic::Ordering;

    /// JS 接口名，必须和 CHROME_JS 里的 window.pzBridge 一致
    const BRIDGE_NAME: &str = "pzBridge";

    thread_local! {
        // 类型用 AnyObject：objc2-web-kit 0.3 只给 macOS 导出了 WKWebView 类型
        static WEB: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
        static HANDLER: RefCell<Option<Retained<CloseHandler>>> = const { RefCell::new(None) };
        static CONTROLLER: RefCell<Option<Retained<WKUserContentController>>> = const { RefCell::new(None) };
    }

    define_class! {
        #[unsafe(super = NSObject)]
        #[thread_kind = MainThreadOnly]
        struct CloseHandler;

        unsafe impl NSObjectProtocol for CloseHandler {}

        unsafe impl WKScriptMessageHandler for CloseHandler {
            #[unsafe(method(userContentController:didReceiveScriptMessage:))]
            fn did_receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
                let body = unsafe { message.body() };
                if let Some(text) = body.downcast_ref::<NSString>() {
                    if text.to_string() == "close" {
                        CLOSE_REQUESTED.store(true, Ordering::SeqCst);
                    }
                }
            }
        }
    }

    impl CloseHandler {
        fn new(mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(());
            unsafe { msg_send![super(this), init] }
        }
    }

    /// 找一个真正显示着的窗口（miniquad 自己建的 window 不一定挂在 scene 上）
    fn visible_window(app: &UIApplication) -> Option<Retained<UIWindow>> {
        #[allow(deprecated)]
        {
            let windows = app.windows();
            if let Some(w) = windows.iter().find(|w| w.isKeyWindow()) {
                return Some(w);
            }
            if let Some(w) = windows.iter().find(|w| !w.isHidden() && w.rootViewController().is_some()) {
                return Some(w);
            }
        }
        let scenes = app.connectedScenes();
        for scene in scenes.iter() {
            if let Ok(scene) = scene.downcast::<UIWindowScene>() {
                let windows = scene.windows();
                if let Some(w) = windows.iter().find(|w| !w.isHidden()) {
                    return Some(w);
                }
            }
        }
        None
    }

    pub fn open(url: &str, _name: &str) -> Result<()> {
        close();
        let mtm = MainThreadMarker::new().ok_or_else(|| anyhow!("不在主线程，无法创建 WKWebView"))?;
        let app = UIApplication::sharedApplication(mtm);
        let window = visible_window(&app).ok_or_else(|| anyhow!("找不到可用窗口"))?;

        unsafe {
            let config = WKWebViewConfiguration::new(mtm);

            // 网页数据落在沙盒里，跨启动保留
            let store = WKWebsiteDataStore::defaultDataStore(mtm);
            config.setWebsiteDataStore(&store);

            let controller = WKUserContentController::new(mtm);
            let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                WKUserScript::alloc(mtm),
                &NSString::from_str(CHROME_JS),
                WKUserScriptInjectionTime::AtDocumentEnd,
                false,
            );
            controller.addUserScript(&script);

            let handler = CloseHandler::new(mtm);
            controller.addScriptMessageHandler_name(
                ProtocolObject::from_ref(&*handler),
                &NSString::from_str(BRIDGE_NAME),
            );
            config.setUserContentController(&controller);

            // WKWebView 按类名建（见 WEB 那行注释），铺满整个窗口并跟随尺寸
            let cls = AnyClass::get(c"WKWebView").ok_or_else(|| anyhow!("系统没有 WKWebView"))?;
            let allocated: *mut AnyObject = msg_send![cls, alloc];
            if allocated.is_null() {
                return Err(anyhow!("创建 WKWebView 失败"));
            }
            let raw_view: *mut AnyObject =
                msg_send![allocated, initWithFrame: window.bounds(), configuration: &*config];
            let webview = Retained::from_raw(raw_view).ok_or_else(|| anyhow!("创建 WKWebView 失败"))?;

            let _: () = msg_send![
                &*webview,
                setAutoresizingMask: UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight
            ];

            let nsurl = NSURL::URLWithString(&NSString::from_str(url)).ok_or_else(|| anyhow!("网址无效：{url}"))?;
            let request = NSURLRequest::requestWithURL(&nsurl);
            let _: Option<Retained<AnyObject>> = msg_send![&*webview, loadRequest: &*request];
            let _: () = msg_send![&*window, addSubview: &*webview];

            WEB.with(|w| *w.borrow_mut() = Some(webview));
            HANDLER.with(|h| *h.borrow_mut() = Some(handler));
            CONTROLLER.with(|c| *c.borrow_mut() = Some(controller));
        }
        Ok(())
    }

    pub fn close() {
        let web = WEB.with(|w| w.borrow_mut().take());
        if let Some(web) = web {
            let _: () = unsafe { msg_send![&*web, removeFromSuperview] };
        }
        CONTROLLER.with(|c| {
            if let Some(controller) = c.borrow_mut().take() {
                unsafe { controller.removeScriptMessageHandlerForName(&NSString::from_str(BRIDGE_NAME)) };
            }
        });
        HANDLER.with(|h| {
            let _ = h.borrow_mut().take();
        });
        CLOSE_REQUESTED.store(false, Ordering::SeqCst);
    }

    pub fn is_open() -> bool {
        WEB.with(|w| w.borrow().is_some())
    }

    pub fn poll_close() {
        if take_close_request() {
            close();
        }
    }

    /// iOS 上全屏由系统的窗口决定，这里不需要额外处理
    pub fn set_borderless_fullscreen(_on: bool) -> bool {
        false
    }
}

#[cfg(not(any(target_os = "windows", target_os = "android", target_os = "ios")))]
mod imp {
    use anyhow::{bail, Result};

    pub fn open(_url: &str, _name: &str) -> Result<()> {
        bail!("内置浏览器目前只在 Windows / Android / iOS 提供")
    }

    pub fn close() {}

    pub fn is_open() -> bool {
        false
    }

    pub fn poll_close() {}

    pub fn set_borderless_fullscreen(_on: bool) -> bool {
        false
    }
}

#[cfg(target_os = "android")]
mod android_extra {
    pub fn set_borderless_fullscreen(_on: bool) -> bool {
        false
    }
}

#[cfg(target_os = "windows")]
pub use imp::set_borderless_fullscreen;

#[cfg(target_os = "android")]
pub use android_extra::set_borderless_fullscreen;

#[cfg(any(target_os = "ios", not(any(target_os = "windows", target_os = "android"))))]
pub use imp::set_borderless_fullscreen;


pub use imp::{close, is_open, open, poll_close};
