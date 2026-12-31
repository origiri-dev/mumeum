//! What the preview knows about a file: whether it is an image or a video, and the facts it shows for an image.

use std::path::Path;

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "bmp", "gif", "svg", "webp"];
const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "mpg", "mpeg", "ogv",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
}

impl MediaKind {
    /// The kind written into a memo's `@meta` (`type:`).
    pub fn as_str(self) -> &'static str {
        match self {
            MediaKind::Image => "image",
            MediaKind::Video => "video",
        }
    }
}

/// The kind of media `path` is, by extension (case-insensitive); `None` for anything else.
pub fn kind_of(path: &Path) -> Option<MediaKind> {
    let ext = path.extension()?.to_str()?.to_lowercase();
    if IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        Some(MediaKind::Image)
    } else if VIDEO_EXTENSIONS.contains(&ext.as_str()) {
        Some(MediaKind::Video)
    } else {
        None
    }
}

/// The extensions the file picker offers (images and videos).
pub fn picker_extensions() -> Vec<&'static str> {
    IMAGE_EXTENSIONS
        .iter()
        .chain(VIDEO_EXTENSIONS)
        .copied()
        .collect()
}

/// "1.5 MB" style size.
pub fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// The line under the picture: its size on disk and, for an image, its pixel size ("1920 × 1080 · 1.5 MB").
pub fn describe(path: &Path) -> String {
    let size = std::fs::metadata(path)
        .map(|m| format_size(m.len()))
        .unwrap_or_default();
    match kind_of(path) {
        Some(MediaKind::Image) => match image::image_dimensions(path) {
            Ok((w, h)) => format!("{w} × {h} · {size}"),
            Err(_) => size,
        },
        _ => size,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_are_recognised_by_extension_case_insensitively() {
        assert_eq!(kind_of(Path::new("a/b/photo.PNG")), Some(MediaKind::Image));
        assert_eq!(kind_of(Path::new("clip.mkv")), Some(MediaKind::Video));
        assert_eq!(kind_of(Path::new("notes.tmt")), None);
        assert_eq!(kind_of(Path::new("noext")), None);
        assert_eq!(MediaKind::Video.as_str(), "video");
        assert!(picker_extensions().contains(&"webp") && picker_extensions().contains(&"mp4"));
    }

    #[test]
    fn sizes_are_formatted_in_b_kb_mb() {
        assert_eq!(format_size(12), "12 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(3 * 1024 * 1024), "3.0 MB");
    }

    #[test]
    fn describe_gives_pixel_size_for_an_image_and_only_the_size_otherwise() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("a.png");
        image::RgbImage::new(7, 5).save(&png).unwrap();
        let text = describe(&png);
        assert!(text.starts_with("7 × 5 · "), "{text}");
        let broken = dir.path().join("b.png");
        std::fs::write(&broken, b"nope").unwrap();
        assert_eq!(describe(&broken), "4 B");
        let clip = dir.path().join("c.mp4");
        std::fs::write(&clip, b"xx").unwrap();
        assert_eq!(describe(&clip), "2 B");
    }
}
