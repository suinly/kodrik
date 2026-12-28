use serde::{Deserialize, Serialize};

pub const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;

#[derive(Clone, Deserialize, Serialize)]
// ponytail: store image bytes in session JSON; use an artifact store if long image histories grow too large.
pub struct Image {
    pub data_url: String,
    pub width: u32,
    pub height: u32,
}

// Keep image payloads out of progress/debug output.
impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Image")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "image-input")]
impl Image {
    pub fn from_bytes(bytes: &[u8]) -> anyhow::Result<Self> {
        use std::io::Cursor;

        use anyhow::{Context, ensure};
        use base64::{Engine, engine::general_purpose::STANDARD};
        use image::{ImageDecoder, ImageFormat, ImageReader, Limits};

        ensure!(bytes.len() <= MAX_IMAGE_BYTES, "Image exceeds 20 MiB");
        let format = image::guess_format(bytes).context("Unrecognized image format")?;
        ensure!(
            matches!(
                format,
                ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
            ),
            "Only PNG, JPEG and WebP images are supported"
        );
        let mut limits = Limits::default();
        limits.max_image_width = Some(16_384);
        limits.max_image_height = Some(16_384);
        limits.max_alloc = Some(128 * 1024 * 1024);
        let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
        reader.limits(limits);
        let decoder = reader.into_decoder().context("Invalid image")?;
        let (width, height) = decoder.dimensions();
        ensure!(
            width > 0 && height > 0 && u64::from(width) * u64::from(height) <= 32_000_000,
            "Image must contain 1–32 million pixels"
        );
        // Decode for validation; retain the original bytes and dimensions for GUI coordinates.
        image::DynamicImage::from_decoder(decoder).context("Invalid image data")?;
        Ok(Self {
            data_url: format!(
                "data:{};base64,{}",
                format.to_mime_type(),
                STANDARD.encode(bytes)
            ),
            width,
            height,
        })
    }
}
