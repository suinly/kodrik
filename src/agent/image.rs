pub use agent_protocol::{Image, MAX_IMAGE_BYTES};

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use image::ImageFormat;
    use std::io::Cursor;

    pub fn sample(format: ImageFormat) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image::RgbImage::from_pixel(2, 3, image::Rgb([255, 0, 0]))
            .write_to(&mut bytes, format)
            .unwrap();
        bytes.into_inner()
    }

    #[test]
    fn images_accept_twenty_mib_but_not_more() {
        let mut bytes = sample(ImageFormat::Png);
        bytes.resize(20 * 1024 * 1024, 0);
        assert!(Image::from_bytes(&bytes).is_ok());
        bytes.push(0);
        assert!(Image::from_bytes(&bytes).is_err());
    }

    #[test]
    fn validates_supported_images_preserving_bytes_and_dimensions() {
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
            let bytes = sample(format);
            let image = Image::from_bytes(&bytes).unwrap();
            assert_eq!((image.width, image.height), (2, 3));
            let (prefix, encoded) = image.data_url.split_once(',').unwrap();
            assert_eq!(prefix, format!("data:{};base64", format.to_mime_type()));
            assert_eq!(STANDARD.decode(encoded).unwrap(), bytes);
            assert!(!format!("{image:?}").contains(encoded));
        }
    }

    #[test]
    fn rejects_invalid_oversized_and_excessive_dimension_images() {
        for bytes in [
            vec![],
            b"not an image".to_vec(),
            b"\x89PNG\r\n\x1a\n".to_vec(),
            vec![0; MAX_IMAGE_BYTES + 1],
        ] {
            assert!(Image::from_bytes(&bytes).is_err());
        }
        let mut bytes = Cursor::new(Vec::new());
        image::RgbImage::new(16_385, 1)
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        assert!(Image::from_bytes(bytes.get_ref()).is_err());
    }
}
