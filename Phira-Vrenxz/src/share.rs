//! 成绩图导出之后的平台落地：
//!
//! * Android：把生成好的 PNG 直接写进系统相册（`Pictures/Phira-Vrenxz`），
//!   由 `MainActivity.saveImageToGallery` 走 MediaStore 完成；
//! * iOS：生成好之后弹系统分享面板（`UIActivityViewController`），
//!   实现在 `xcode/Phira-Vrenxz/ViewController.swift` 的 `phira_share_image`；
//! * 桌面端：文件本来就落在 `data/` 里，交给用户自己看，不用额外动作。

use anyhow::Result;
use std::path::Path;

/// 把刚导出的成绩图交给系统
pub fn deliver_image(path: &Path) -> Result<()> {
    #[cfg(target_os = "android")]
    {
        android_save_to_gallery(path)
    }
    #[cfg(target_os = "ios")]
    {
        ios_share(path)
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let _ = path;
        Ok(())
    }
}

/// 平台落地按钮上该写什么（桌面端保持「导出成绩图」）
pub fn deliver_label() -> &'static str {
    if cfg!(target_os = "android") {
        "保存到相册"
    } else if cfg!(target_os = "ios") {
        "分享成绩图"
    } else {
        "导出成绩图"
    }
}

#[cfg(target_os = "android")]
fn android_save_to_gallery(path: &Path) -> Result<()> {
    use anyhow::anyhow;

    // 相册里显示的文件名，用绝对路径交给 Java 侧读文件
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let abs = abs.to_string_lossy().to_string();
    let c_path = std::ffi::CString::new(abs.as_bytes())?;

    unsafe {
        let env = miniquad::native::attach_jni_env();
        if env.is_null() {
            return Err(anyhow!("拿不到 JNIEnv"));
        }
        let ctx = ndk_context::android_context().context();
        if ctx.is_null() {
            return Err(anyhow!("拿不到 Android Context"));
        }
        let class = (**env).GetObjectClass.unwrap()(env, ctx);
        if class.is_null() {
            return Err(anyhow!("取 MainActivity 类失败"));
        }
        let method = (**env).GetMethodID.unwrap()(
            env,
            class,
            c"saveImageToGallery".as_ptr() as _,
            c"(Ljava/lang/String;)V".as_ptr() as _,
        );
        if method.is_null() {
            (**env).DeleteLocalRef.unwrap()(env, class);
            return Err(anyhow!("MainActivity 里没有 saveImageToGallery"));
        }
        let jpath = (**env).NewStringUTF.unwrap()(env, c_path.as_ptr());
        (**env).CallVoidMethod.unwrap()(env, ctx, method, jpath);
        if !jpath.is_null() {
            (**env).DeleteLocalRef.unwrap()(env, jpath);
        }
        (**env).DeleteLocalRef.unwrap()(env, class);
    }
    Ok(())
}

#[cfg(target_os = "ios")]
fn ios_share(path: &Path) -> Result<()> {
    use std::os::raw::{c_char, c_void};

    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let abs = abs.to_string_lossy().to_string();
    let c_path = std::ffi::CString::new(abs.as_bytes())?;

    // Swift 侧（xcode/Phira-Vrenxz/ViewController.swift）用 @_cdecl 导出
    // phira_share_image。这里如果直接 extern 声明，bin 链接时必须解析这个符号，
    // 而 Swift 符号不在 Rust 的链接输入里（iOS CI 就是这么挂的 undefined symbol）。
    // 改成运行时按名字查：查到就调，查不到就静默跳过，不影响启动。
    unsafe extern "C" {
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }
    let rtld_default = (-2isize) as *mut c_void;
    let name = std::ffi::CString::new("phira_share_image")?;

    unsafe {
        let sym = dlsym(rtld_default, name.as_ptr());
        if sym.is_null() {
            return Ok(());
        }
        let f: unsafe extern "C" fn(*const c_char) = std::mem::transmute(sym);
        f(c_path.as_ptr());
    }
    Ok(())
}
