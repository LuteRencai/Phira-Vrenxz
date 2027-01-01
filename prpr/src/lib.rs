pub mod bin;
pub mod config;
pub mod core;
pub mod dir;
pub mod ext;
pub mod fs;
pub mod gamepad;
pub mod hud;
#[cfg(target_os = "ios")]
pub mod ios_input;
pub mod info;
pub mod judge;
pub mod parallel;
pub mod pack;
pub mod parse;
pub mod particle;
pub mod replay;
pub mod scene;
pub mod shortcut;
pub mod task;
pub mod time;
pub mod touchpad;
pub mod ui;

#[cfg(feature = "log")]
pub mod log;

#[rustfmt::skip]
#[cfg(closed)]
pub mod inner;

pub use scene::Main;

pub fn build_conf() -> macroquad::window::Conf {
    macroquad::window::Conf {
        window_title: "Phira-Vrenxz".to_string(),
        window_width: 973,
        window_height: 608,
        ..Default::default()
    }
}

#[cfg(target_os = "windows")]
pub fn set_swap_interval(interval: i32) {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryA(name: *const u8) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }
    unsafe {
        let module = LoadLibraryA(b"opengl32.dll\0".as_ptr());
        if module.is_null() {
            tracing::warn!("set_swap_interval: failed to load opengl32.dll");
            return;
        }
        // wglSwapIntervalEXT 是 WGL 扩展，不是 opengl32.dll 的导出符号，
        // 必须经 wglGetProcAddress 取（而且要保证当前线程有活动的 GL 上下文）。
        // 以前直接 GetProcAddress("wglSwapIntervalEXT") 永远失败 —— 于是
        // 「垂直同步」开关一直没生效，界面跑在 1000+ fps 上，弹窗后面的页面会整片闪。
        let get = GetProcAddress(module, b"wglGetProcAddress\0".as_ptr());
        let mut addr = std::ptr::null_mut();
        if !get.is_null() {
            let f: unsafe extern "system" fn(*const u8) -> *mut c_void = std::mem::transmute(get);
            addr = f(b"wglSwapIntervalEXT\0".as_ptr());
        }
        if addr.is_null() {
            addr = GetProcAddress(module, b"wglSwapIntervalEXT\0".as_ptr());
        }
        if addr.is_null() {
            tracing::warn!("set_swap_interval: wglSwapIntervalEXT not available");
            return;
        }
        let f: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(addr);
        f(interval);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn set_swap_interval(_interval: i32) {
    tracing::warn!("set_swap_interval: runtime vsync switching not supported on this platform");
}
