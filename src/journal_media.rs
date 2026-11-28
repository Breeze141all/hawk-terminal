use std::path::{Path, PathBuf};

const MAX_IMAGE_FILE_BYTES: u64 = 25 * 1024 * 1024;
const MAX_IMAGE_WIDTH: u32 = 8192;
const MAX_IMAGE_HEIGHT: u32 = 8192;
const MAX_IMAGE_DECODE_ALLOC: u64 = 256 * 1024 * 1024;

/// Ensures the journal images storage directory exists.
pub fn ensure_journal_images_dir() -> Result<PathBuf, String> {
    let dir = data::journal_images_dir();
    if !dir.exists() {
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Failed to create journal images dir: {e}"))?;
    }
    Ok(dir)
}

fn validate_image_dimensions(width: usize, height: usize) -> Result<(u32, u32), String> {
    if width == 0 || height == 0 {
        return Err("Image has zero dimensions".to_string());
    }
    let w = u32::try_from(width).map_err(|_| "Image width exceeds bounds".to_string())?;
    let h = u32::try_from(height).map_err(|_| "Image height exceeds bounds".to_string())?;
    if w > MAX_IMAGE_WIDTH || h > MAX_IMAGE_HEIGHT {
        return Err(format!(
            "Image dimensions {w}x{h} exceed maximum allowed {MAX_IMAGE_WIDTH}x{MAX_IMAGE_HEIGHT}"
        ));
    }
    let alloc_bytes = u64::from(w)
        .checked_mul(u64::from(h))
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "Image allocation size overflow".to_string())?;
    if alloc_bytes > MAX_IMAGE_DECODE_ALLOC {
        return Err(format!(
            "Image decoded buffer ({alloc_bytes} bytes) exceeds limit ({MAX_IMAGE_DECODE_ALLOC} bytes)"
        ));
    }
    Ok((w, h))
}

/// Attempts to read an image from the system clipboard (either raw image bytes or file path text)
/// and saves both the full-size PNG and a downscaled thumbnail (max 320x180).
/// Returns the saved relative file name (e.g. `<uuid>.png`).
pub fn save_clipboard_image() -> Result<String, String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| format!("Clipboard error: {e}"))?;

    // 1. Try reading raw image data from clipboard (e.g. Snipping Tool, PrtScn, browser copy)
    if let Ok(img_data) = clipboard.get_image() {
        let (width, height) = validate_image_dimensions(img_data.width, img_data.height)?;
        let bytes = img_data.bytes.into_owned();

        let rgba_img = image::RgbaImage::from_raw(width, height, bytes)
            .ok_or_else(|| "Failed to construct RGBA image from clipboard data".to_string())?;

        return save_rgba_image_and_thumb(&rgba_img);
    }

    // 2. Fallback: check if clipboard text is a valid path to an image file
    if let Ok(text) = clipboard.get_text() {
        let trimmed = text.trim().trim_matches('"');
        let path = Path::new(trimmed);
        if path.exists()
            && path.is_file()
            && let Some(ext) = path.extension().and_then(|s| s.to_str())
            && matches!(
                ext.to_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp" | "bmp"
            )
        {
            return import_local_image_file(path);
        }
    }

    Err(
        "No image found in clipboard. Take a screenshot (Win+Shift+S or PrtScn) and try again."
            .to_string(),
    )
}

/// Asynchronous wrapper around [`save_clipboard_image`] running off the UI thread.
pub async fn save_clipboard_image_async() -> Result<String, String> {
    tokio::task::spawn_blocking(save_clipboard_image)
        .await
        .map_err(|e| format!("Clipboard image task failed: {e}"))?
}

/// Imports an image from an external local file path, enforcing file size, dimension,
/// and memory allocation caps before decoding, then saves it as PNG + thumbnail.
pub fn import_local_image_file(source: &Path) -> Result<String, String> {
    let meta =
        std::fs::metadata(source).map_err(|e| format!("Failed to inspect image file: {e}"))?;
    if meta.len() > MAX_IMAGE_FILE_BYTES {
        return Err(format!(
            "Image file exceeds maximum allowed size of {} MiB",
            MAX_IMAGE_FILE_BYTES / (1024 * 1024)
        ));
    }

    let mut reader = image::ImageReader::open(source)
        .map_err(|e| format!("Failed to open image file: {e}"))?
        .with_guessed_format()
        .map_err(|e| format!("Failed to detect image format: {e}"))?;

    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_WIDTH);
    limits.max_image_height = Some(MAX_IMAGE_HEIGHT);
    limits.max_alloc = Some(MAX_IMAGE_DECODE_ALLOC);
    reader.limits(limits);

    let img = reader
        .decode()
        .map_err(|e| format!("Failed to decode image file: {e}"))?;
    let rgba = img.to_rgba8();
    save_rgba_image_and_thumb(&rgba)
}

/// Asynchronous wrapper around [`import_local_image_file`] running off the UI thread.
pub async fn import_local_image_file_async(source: PathBuf) -> Result<String, String> {
    tokio::task::spawn_blocking(move || import_local_image_file(&source))
        .await
        .map_err(|e| format!("Image import task failed: {e}"))?
}

/// Helper to save full-size PNG and thumbnail given an RgbaImage.
fn save_rgba_image_and_thumb(rgba_img: &image::RgbaImage) -> Result<String, String> {
    ensure_journal_images_dir()?;

    let file_id = uuid::Uuid::new_v4();
    let file_name = format!("{file_id}.png");
    let full_path = data::journal_image_path(&file_name);
    let thumb_path = data::journal_thumb_path(&file_name);

    // Save full-size image
    rgba_img
        .save(&full_path)
        .map_err(|e| format!("Failed to save full image: {e}"))?;

    // Generate and save downscaled thumbnail (max 320x180 preserving aspect ratio)
    let thumb = image::imageops::thumbnail(rgba_img, 320, 180);
    if let Err(e) = thumb.save(&thumb_path) {
        log::warn!("Failed to save journal thumbnail {:?}: {e}", thumb_path);
    }

    Ok(file_name)
}

/// Opens native OS file picker to select an image file asynchronously without blocking the UI thread.
pub async fn pick_image_file_async() -> Option<PathBuf> {
    let handle = rfd::AsyncFileDialog::new()
        .set_title("Select Chart Image or Screenshot")
        .add_filter(
            "Images (*.png, *.jpg, *.jpeg, *.webp, *.bmp)",
            &["png", "jpg", "jpeg", "webp", "bmp"],
        )
        .pick_file()
        .await;

    handle.map(|h| h.path().to_path_buf())
}

/// Opens native OS file picker to select an image file synchronously.
pub fn pick_image_file() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Select Chart Image or Screenshot")
        .add_filter(
            "Images (*.png, *.jpg, *.jpeg, *.webp, *.bmp)",
            &["png", "jpg", "jpeg", "webp", "bmp"],
        )
        .pick_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_save_rgba_image_and_thumb() {
        // Create a 10x10 dummy image
        let img = image::RgbaImage::new(10, 10);
        let result = save_rgba_image_and_thumb(&img);
        assert!(result.is_ok());

        let file_name = result.unwrap();
        let full_path = data::journal_image_path(&file_name);
        let thumb_path = data::journal_thumb_path(&file_name);

        assert!(full_path.exists());
        assert!(thumb_path.exists());

        // Cleanup
        data::delete_journal_image_files(&file_name);
        assert!(!full_path.exists());
        assert!(!thumb_path.exists());
    }

    #[test]
    fn test_import_local_image_rejects_png_dimension_bomb() {
        // Minimal PNG with 100_000 x 100_000 IHDR header (would OOM if decoded unbounded)
        let dir = std::env::temp_dir().join(format!("hawk-img-bomb-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bomb.png");

        let mut bytes = Vec::new();
        bytes.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        // IHDR chunk length = 13
        bytes.extend_from_slice(&13u32.to_be_bytes());
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(b"IHDR");
        ihdr.extend_from_slice(&100_000u32.to_be_bytes());
        ihdr.extend_from_slice(&100_000u32.to_be_bytes());
        ihdr.push(8); // bit depth
        ihdr.push(6); // RGBA
        ihdr.push(0); // compression
        ihdr.push(0); // filter
        ihdr.push(0); // interlace
        // Simple CRC32 over ihdr
        let crc = crc32_ieee(&ihdr);
        bytes.extend_from_slice(&ihdr);
        bytes.extend_from_slice(&crc.to_be_bytes());
        std::fs::write(&path, &bytes).unwrap();

        let err = import_local_image_file(&path).unwrap_err();
        assert!(
            err.contains("Failed to decode") || err.contains("exceed"),
            "unexpected error: {err}"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn test_validate_image_dimensions_rejects_oversized() {
        assert!(validate_image_dimensions(8192, 8192).is_ok());
        assert!(validate_image_dimensions(8193, 100).is_err());
        assert!(validate_image_dimensions(100, 8193).is_err());
        assert!(validate_image_dimensions(0, 100).is_err());
    }

    fn crc32_ieee(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    #[tokio::test]
    async fn test_ter09_async_file_dialog_future() {
        fn assert_send<T: Send>(_: T) {}
        let fut = pick_image_file_async();
        assert_send(fut);
    }
}
