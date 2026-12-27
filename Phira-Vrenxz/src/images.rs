use anyhow::{Context, Result};
use image::imageops::thumbnail;
use image::DynamicImage;
use prpr::ext::SafeTexture;
use std::future::Future;
use std::path::Path;

pub const THUMBNAIL_WIDTH: u32 = 347;
pub const THUMBNAIL_HEIGHT: u32 = 200;

pub struct Images;
impl Images {
    pub fn into_texture(tex: (DynamicImage, Option<DynamicImage>)) -> (SafeTexture, SafeTexture) {
        match tex {
            (thumb, Some(full)) => (thumb.into(), full.into()),
            (thumb, None) => {
                let tex: SafeTexture = thumb.into();
                (tex.clone(), tex)
            }
        }
    }

    /// 模糊背景的采样宽度：480 宽放大到全屏依然平滑（旧值是 160，放大 16 倍后会有块状感）
    pub const BLUR_WIDTH: u32 = 480;
    /// 真·高斯模糊：先缩到 480 宽，再做半径 18 的高斯模糊，放大铺满全屏就是柔和的曲绘画高斯模糊背景。
    pub fn blurred(image: &DynamicImage) -> DynamicImage {
        let aspect = image.width() as f32 / image.height().max(1) as f32;
        let w = Self::BLUR_WIDTH.min(image.width().max(1));
        let h = ((w as f32 / aspect) as u32).max(1);
        let small = image.resize_exact(w, h, image::imageops::FilterType::Triangle);
        DynamicImage::ImageRgba8(image::imageops::blur(&small, 18.))
    }

    pub fn thumbnail(image: &DynamicImage) -> DynamicImage {
        let width = (image.width() as f32 / image.height() as f32 * THUMBNAIL_HEIGHT as f32).ceil() as u32;
        DynamicImage::ImageRgba8(thumbnail(image, width, THUMBNAIL_HEIGHT))
    }

    pub async fn local_or_else(path: impl AsRef<Path>, task: impl Future<Output = Result<DynamicImage>>) -> Result<DynamicImage> {
        let path = path.as_ref();
        Ok(if path.exists() {
            image::load_from_memory(&tokio::fs::read(path).await.context("Failed to read image")?)?
        } else {
            let image = task.await?;
            #[cfg(not(target_env = "ohos"))]
            {
                image.save_with_format(path, image::ImageFormat::Jpeg).context("Failed to save image")?;
            }
            #[cfg(target_env = "ohos")]
            {
                let rgb_image = DynamicImage::ImageRgb8(image.to_rgb8());
                rgb_image
                    .save_with_format(path, image::ImageFormat::Jpeg)
                    .context("Failed to save image")?;
            }
            image
        })
    }
}
