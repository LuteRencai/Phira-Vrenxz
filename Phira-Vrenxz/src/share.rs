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
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let abs = abs.to_string_lossy().to_string();
    let c_path = std::ffi::CString::new(abs.as_bytes())?;

    unsafe extern "C" {
        /// Swift 侧实现：主线程上从最顶层 VC 弹 UIActivityViewController
        fn phira_share_image(path: *const std::os::raw::c_char);
    }

    unsafe { phira_share_image(c_path.as_ptr()) };
    Ok(())
}
