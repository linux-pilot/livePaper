//! macOS cannot play video on the lock screen, but on macOS 14+ the lock
//! screen shows the desktop picture. So we grab a still frame from the video
//! and make it the desktop picture on every screen.

use std::path::{Path, PathBuf};
use std::ptr;
use std::time::{SystemTime, UNIX_EPOCH};

use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSScreen, NSWorkspace};
use objc2_av_foundation::{AVAssetImageGenerator, AVURLAsset};
use objc2_core_media::{kCMTimeZero, CMTime};
use objc2_foundation::{MainThreadMarker, NSDictionary, NSSize, NSString, NSURL};

pub fn support_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home).join("Library/Application Support/LivePaper")
}

/// Set `image` as the desktop (and so the lock screen) picture on every screen.
pub fn set_desktop_picture(image: &Path, mtm: MainThreadMarker) -> Result<(), String> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&image.to_string_lossy()));
    let workspace = NSWorkspace::sharedWorkspace();
    for screen in NSScreen::screens(mtm).iter() {
        unsafe { workspace.setDesktopImageURL_forScreen_options_error(&url, &screen, &NSDictionary::new()) }
            .map_err(|e| e.localizedDescription().to_string())?;
    }
    Ok(())
}

#[allow(deprecated)] // the async replacement needs a run-loop round trip; this runs once per video
/// A frame from about one second into `video`, optionally scaled to fit `max`
/// pixels. Safe to call from any thread.
pub fn grab_frame(video: &Path, max: Option<NSSize>) -> Result<Retained<NSBitmapImageRep>, String> {
    unsafe {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&video.to_string_lossy()));
        let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
        let generator = AVAssetImageGenerator::assetImageGeneratorWithAsset(&asset);
        generator.setAppliesPreferredTrackTransform(true);
        if let Some(max) = max {
            generator.setMaximumSize(max);
        }
        // A second in avoids black fade-in frames; fall back to the start for very short clips.
        let image = generator
            .copyCGImageAtTime_actualTime_error(CMTime::with_seconds(1.0, 600), ptr::null_mut())
            .or_else(|_| generator.copyCGImageAtTime_actualTime_error(kCMTimeZero, ptr::null_mut()))
            .map_err(|e| e.localizedDescription().to_string())?;
        Ok(NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &image))
    }
}

/// Save a full-size frame of `video` as a PNG. Slow; safe off the main thread.
pub fn extract_frame(video: &str) -> Result<PathBuf, String> {
    let png = unsafe {
        grab_frame(Path::new(video), None)?
            .representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }
    .ok_or("Could not encode the frame as PNG")?;

    let dir = support_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // macOS caches the desktop picture by path, so each frame gets a new name.
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with("lockscreen-") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let path = dir.join(format!("lockscreen-{secs}.png"));
    if !png.writeToFile_atomically(&NSString::from_str(&path.to_string_lossy()), true) {
        return Err(format!("Could not write {}", path.display()));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    /// `LIVEPAPER_TEST_VIDEO=/path/to/clip.mp4 cargo test` (skipped without it).
    /// Only extracts the frame; does not touch the desktop picture.
    #[test]
    fn extracts_a_frame() {
        let Ok(video) = std::env::var("LIVEPAPER_TEST_VIDEO") else { return };
        let png = super::extract_frame(&video).expect("frame");
        assert!(std::fs::metadata(&png).unwrap().len() > 1000);
        println!("{}", png.display());
    }
}
