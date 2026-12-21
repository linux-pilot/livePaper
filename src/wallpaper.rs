//! Desktop-level windows that show a looping, muted video.
//!
//! The video is decoded by AVFoundation on Apple Silicon's hardware media
//! engine, and one player feeds a layer on every screen, so each frame is
//! decoded once however many displays are attached.

use objc2::rc::Retained;
use objc2::MainThreadOnly;
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSScreen, NSView, NSWindow, NSWindowAnimationBehavior,
    NSWindowCollectionBehavior, NSWindowOcclusionState, NSWindowStyleMask,
};
use objc2_av_foundation::{
    AVLayerVideoGravityResizeAspectFill, AVPlayerItem, AVPlayerLayer, AVPlayerLooper,
    AVQueuePlayer,
};
use objc2_core_graphics::{CGWindowLevelForKey, CGWindowLevelKey};
use objc2_foundation::{MainThreadMarker, NSArray, NSPoint, NSRect, NSString, NSURL};
use objc2_quartz_core::CALayer;

pub struct Wallpaper {
    player: Retained<AVQueuePlayer>,
    looper: Retained<AVPlayerLooper>,
    windows: Vec<Retained<NSWindow>>,
    playing: bool,
}

impl Wallpaper {
    pub fn new(path: &str, mtm: MainThreadMarker) -> Self {
        let (player, looper) = unsafe {
            let url = NSURL::fileURLWithPath(&NSString::from_str(path));
            let item = AVPlayerItem::playerItemWithURL(&url, mtm);
            let player = AVQueuePlayer::queuePlayerWithItems(&NSArray::new(), mtm);
            player.setMuted(true);
            // AVPlayer keeps the display awake by default; a wallpaper must not.
            player.setPreventsDisplaySleepDuringVideoPlayback(false);
            player.setAllowsExternalPlayback(false);
            let looper = AVPlayerLooper::playerLooperWithPlayer_templateItem(&player, &item);
            (player, looper)
        };
        let mut wallpaper = Self { player, looper, windows: Vec::new(), playing: false };
        wallpaper.rebuild_windows(mtm);
        wallpaper
    }

    /// One borderless window per screen, just below the desktop icons.
    pub fn rebuild_windows(&mut self, mtm: MainThreadMarker) {
        for window in self.windows.drain(..) {
            window.close();
        }
        let level = CGWindowLevelForKey(CGWindowLevelKey::DesktopWindowLevelKey) as isize;
        for screen in NSScreen::screens(mtm).iter() {
            let frame = screen.frame();
            let window = unsafe {
                NSWindow::initWithContentRect_styleMask_backing_defer(
                    NSWindow::alloc(mtm),
                    frame,
                    NSWindowStyleMask::Borderless,
                    NSBackingStoreType::Buffered,
                    false,
                )
            };
            unsafe { window.setReleasedWhenClosed(false) };
            window.setLevel(level);
            window.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::Stationary
                    | NSWindowCollectionBehavior::IgnoresCycle
                    | NSWindowCollectionBehavior::FullScreenNone,
            );
            window.setIgnoresMouseEvents(true);
            window.setHasShadow(false);
            window.setOpaque(true);
            window.setBackgroundColor(Some(&NSColor::blackColor()));
            window.setAnimationBehavior(NSWindowAnimationBehavior::None);

            let view = NSView::initWithFrame(NSView::alloc(mtm), NSRect::new(NSPoint::ZERO, frame.size));
            let layer = unsafe { AVPlayerLayer::playerLayerWithPlayer(Some(&self.player)) };
            unsafe {
                if let Some(gravity) = AVLayerVideoGravityResizeAspectFill {
                    layer.setVideoGravity(gravity);
                }
            }
            layer.setContentsScale(screen.backingScaleFactor());
            let layer: &CALayer = &layer;
            view.setLayer(Some(layer));
            view.setWantsLayer(true);
            window.setContentView(Some(&view));
            window.setFrame_display(frame, false);
            window.orderFront(None);
            self.windows.push(window);
        }
    }

    /// True if any part of the wallpaper is on screen (not covered by windows,
    /// a full-screen app, the lock screen or a sleeping display).
    pub fn is_visible(&self) -> bool {
        self.windows
            .iter()
            .any(|w| w.occlusionState().contains(NSWindowOcclusionState::Visible))
    }

    pub fn set_playing(&mut self, play: bool) {
        if play == self.playing {
            return;
        }
        unsafe {
            if play {
                self.player.play();
            } else {
                self.player.pause();
            }
        }
        self.playing = play;
        eprintln!("livepaper: {}", if play { "playing" } else { "paused" });
    }
}

impl Drop for Wallpaper {
    fn drop(&mut self) {
        unsafe {
            self.looper.disableLooping();
            self.player.pause();
            self.player.removeAllItems();
        }
        for window in self.windows.drain(..) {
            window.close();
        }
    }
}
