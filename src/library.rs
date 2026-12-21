//! The wallpaper folder: which videos it holds, and small cached thumbnails
//! for the drawer.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSBitmapImageFileType, NSImageCompressionFactor};
use objc2_foundation::{NSDictionary, NSNumber, NSSize, NSString};

use crate::lockscreen::grab_frame;

const VIDEO_EXTENSIONS: &[&str] = &["mp4", "mov", "m4v"];

/// Thumbnails are stored at 2x the size the drawer shows them.
const THUMB_MAX: NSSize = NSSize::new(320.0, 180.0);

/// Videos directly inside `folder`, sorted by name.
pub fn scan(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut videos: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| VIDEO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        })
        .filter(|p| !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
        .collect();
    videos.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    videos
}

fn cache_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home).join("Library/Caches/LivePaper/thumbnails")
}

/// Where the thumbnail for `video` lives. The name changes when the file
/// does, so an edited video gets a fresh thumbnail.
pub fn thumbnail_path(video: &Path) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    video.hash(&mut hasher);
    if let Ok(meta) = std::fs::metadata(video) {
        meta.len().hash(&mut hasher);
        meta.modified().ok().hash(&mut hasher);
    }
    cache_dir().join(format!("{:016x}.jpg", hasher.finish()))
}

/// Make any thumbnails that are missing and delete ones no longer used.
/// Slow (decodes a frame per new video), so it runs off the main thread.
/// Returns true if it made at least one.
pub fn update_thumbnails(videos: &[PathBuf]) -> bool {
    let dir = cache_dir();
    let _ = std::fs::create_dir_all(&dir);
    let wanted: Vec<PathBuf> = videos.iter().map(|v| thumbnail_path(v)).collect();

    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            if !wanted.contains(&entry.path()) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    let mut made_any = false;
    for (video, thumb) in videos.iter().zip(&wanted) {
        if thumb.exists() {
            continue;
        }
        objc2::rc::autoreleasepool(|_| {
            let Ok(frame) = grab_frame(video, Some(THUMB_MAX)) else { return };
            let quality = NSNumber::numberWithDouble(0.8);
            let quality: &AnyObject = &quality;
            let props: Retained<NSDictionary<NSString, AnyObject>> =
                NSDictionary::from_slices(&[unsafe { NSImageCompressionFactor }], &[quality]);
            let jpeg = unsafe { frame.representationUsingType_properties(NSBitmapImageFileType::JPEG, &props) };
            if let Some(jpeg) = jpeg {
                made_any |= jpeg.writeToFile_atomically(&NSString::from_str(&thumb.to_string_lossy()), true);
            }
        });
    }
    made_any
}
