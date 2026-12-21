//! The library drawer: a small dark panel that drops down from the menu bar
//! icon and shows the videos in the wallpaper folder as a row of thumbnails.
//! It only exists while open, so it costs nothing the rest of the time.

use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{sel, AnyThread, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua,
    NSBackingStoreType, NSBezelStyle, NSButton, NSColor, NSFont, NSImage, NSLineBreakMode,
    NSPanel, NSScreen, NSScrollView, NSScrollerStyle, NSTextAlignment, NSTextField, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindowButton, NSWindowDelegate, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{ns_string, MainThreadMarker, NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::kCAGravityResizeAspectFill;

use crate::library;

const WIDTH: f64 = 640.0;
const HEIGHT: f64 = 226.0;
const PAD: f64 = 20.0;
const CARD_W: f64 = 160.0;
const THUMB_H: f64 = 90.0;
const CARD_H: f64 = THUMB_H + 24.0;
const GAP: f64 = 12.0;
const STRIP_H: f64 = CARD_H + 18.0; // room for the overlay scroller

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

pub struct Drawer {
    panel: Retained<NSPanel>,
    folder_label: Retained<NSTextField>,
    strip: Retained<NSScrollView>,
}

impl Drawer {
    pub fn new(target: &AnyObject, window_delegate: &ProtocolObject<dyn NSWindowDelegate>, mtm: MainThreadMarker) -> Self {
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            rect(0.0, 0.0, WIDTH, HEIGHT),
            // Non-activating, like Spotlight: it takes clicks and focus without
            // pulling the app you are using to the background.
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::FullSizeContentView
                | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setTitlebarAppearsTransparent(true);
        panel.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        panel.setMovableByWindowBackground(true);
        panel.setFloatingPanel(true);
        // Panels hide when their app is inactive by default, and a menu bar app usually is.
        panel.setHidesOnDeactivate(false);
        for button in [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton] {
            if let Some(button) = panel.standardWindowButton(button) {
                button.setHidden(true);
            }
        }
        if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
            panel.setAppearance(Some(&dark));
        }
        panel.setDelegate(Some(window_delegate));

        let background = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), rect(0.0, 0.0, WIDTH, HEIGHT));
        background.setMaterial(NSVisualEffectMaterial::HUDWindow);
        background.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        background.setState(NSVisualEffectState::Active);
        panel.setContentView(Some(&background));

        let title = label("LivePaper", &NSFont::boldSystemFontOfSize(15.0), &NSColor::labelColor(), mtm);
        title.setFrame(rect(PAD, HEIGHT - 46.0, 300.0, 20.0));
        background.addSubview(&title);

        let folder_label = label("", &NSFont::systemFontOfSize(11.0), &NSColor::secondaryLabelColor(), mtm);
        folder_label.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        folder_label.setFrame(rect(PAD, HEIGHT - 66.0, WIDTH - 2.0 * PAD - 80.0, 16.0));
        background.addSubview(&folder_label);

        let refresh = icon_button("arrow.clockwise", "Refresh: check the folder for new or removed videos", sel!(refreshLibrary:), target, mtm);
        refresh.setFrame(rect(WIDTH - PAD - 28.0, HEIGHT - 62.0, 28.0, 28.0));
        background.addSubview(&refresh);

        let folder = icon_button("folder", "Choose wallpaper folder", sel!(chooseFolder:), target, mtm);
        folder.setFrame(rect(WIDTH - PAD - 64.0, HEIGHT - 62.0, 28.0, 28.0));
        background.addSubview(&folder);

        let strip = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), rect(0.0, 14.0, WIDTH, STRIP_H));
        strip.setHasHorizontalScroller(true);
        strip.setHasVerticalScroller(false);
        strip.setAutohidesScrollers(true);
        strip.setScrollerStyle(NSScrollerStyle::Overlay);
        strip.setDrawsBackground(false);
        background.addSubview(&strip);

        Self { panel, folder_label, strip }
    }

    /// Show the drawer hanging below `anchor` (the menu bar icon), or centered.
    pub fn show(&self, anchor: Option<NSRect>, mtm: MainThreadMarker) {
        let screen = NSScreen::mainScreen(mtm).map(|s| s.visibleFrame()).unwrap_or(rect(0.0, 0.0, WIDTH, HEIGHT));
        let (x, top) = match anchor {
            Some(a) => (a.origin.x + a.size.width / 2.0 - WIDTH / 2.0, a.origin.y - 6.0),
            None => (screen.origin.x + (screen.size.width - WIDTH) / 2.0, screen.origin.y + screen.size.height * 0.75),
        };
        let max_x = screen.origin.x + screen.size.width - WIDTH - 8.0;
        let x = x.min(max_x).max(screen.origin.x + 8.0);
        self.panel.setFrameTopLeftPoint(NSPoint::new(x, top));
        self.panel.makeKeyAndOrderFront(None);
    }

    pub fn hide(&self) {
        self.panel.orderOut(None);
    }

    /// Rebuild the row of thumbnails. `pickWallpaper:` gets the card's index as its tag.
    pub fn populate(&self, folder: Option<&Path>, videos: &[PathBuf], current: Option<&Path>, target: &AnyObject, mtm: MainThreadMarker) {
        let folder_text = match folder {
            Some(f) => {
                let home = std::env::var("HOME").unwrap_or_default();
                let shown = f.to_string_lossy().replacen(&home, "~", 1);
                format!("{shown}  ·  {} video{}", videos.len(), if videos.len() == 1 { "" } else { "s" })
            }
            None => "No folder chosen".into(),
        };
        self.folder_label.setStringValue(&NSString::from_str(&folder_text));

        let needed = 2.0 * PAD + videos.len() as f64 * (CARD_W + GAP) - GAP;
        let row = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, needed.max(WIDTH), STRIP_H));

        if folder.is_none() {
            let button = unsafe {
                NSButton::buttonWithTitle_target_action(ns_string!("Choose Folder…"), Some(target), Some(sel!(chooseFolder:)), mtm)
            };
            button.setBezelStyle(NSBezelStyle::Push);
            button.setFrame(rect((WIDTH - 140.0) / 2.0, (STRIP_H - 32.0) / 2.0, 140.0, 32.0));
            row.addSubview(&button);
        } else if videos.is_empty() {
            let empty = label("No MP4, MOV or M4V videos in this folder", &NSFont::systemFontOfSize(12.0), &NSColor::secondaryLabelColor(), mtm);
            empty.setAlignment(NSTextAlignment::Center);
            empty.setFrame(rect(0.0, (STRIP_H - 18.0) / 2.0, WIDTH, 18.0));
            row.addSubview(&empty);
        }

        for (index, video) in videos.iter().enumerate() {
            let selected = current == Some(video.as_path());
            let card = card(video, index, selected, target, mtm);
            card.setFrame(rect(PAD + index as f64 * (CARD_W + GAP), STRIP_H - CARD_H - 4.0, CARD_W, CARD_H));
            row.addSubview(&card);
        }
        self.strip.setDocumentView(Some(&row));
    }
}

fn card(video: &Path, index: usize, selected: bool, target: &AnyObject, mtm: MainThreadMarker) -> Retained<NSView> {
    let card = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, CARD_W, CARD_H));

    let thumb = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, CARD_H - THUMB_H, CARD_W, THUMB_H));
    thumb.setWantsLayer(true);
    if let Some(layer) = thumb.layer() {
        layer.setCornerRadius(8.0);
        layer.setMasksToBounds(true);
        layer.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(1.0, 0.08).CGColor()));
        layer.setContentsGravity(unsafe { kCAGravityResizeAspectFill });
        let path = library::thumbnail_path(video);
        // Missing until the background job has made it; the drawer refreshes then.
        if let Some(image) = NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(&path.to_string_lossy())) {
            let image: &AnyObject = &image;
            unsafe { layer.setContents(Some(image)) };
        }
        if selected {
            layer.setBorderWidth(2.5);
            layer.setBorderColor(Some(&NSColor::controlAccentColor().CGColor()));
        }
    }
    card.addSubview(&thumb);

    let name = video.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let color = if selected { NSColor::labelColor() } else { NSColor::secondaryLabelColor() };
    let title = label(&name, &NSFont::systemFontOfSize(11.0), &color, mtm);
    title.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    title.setFrame(rect(2.0, 0.0, CARD_W - 4.0, 16.0));
    card.addSubview(&title);

    // An invisible button over the whole card makes it clickable.
    let button = unsafe { NSButton::buttonWithTitle_target_action(ns_string!(""), Some(target), Some(sel!(pickWallpaper:)), mtm) };
    button.setBordered(false);
    button.setTransparent(true);
    button.setTag(index as isize);
    button.setToolTip(Some(&NSString::from_str(&video.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())));
    button.setFrame(rect(0.0, 0.0, CARD_W, CARD_H));
    card.addSubview(&button);
    card
}

fn label(text: &str, font: &NSFont, color: &NSColor, mtm: MainThreadMarker) -> Retained<NSTextField> {
    let label = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    label.setFont(Some(font));
    label.setTextColor(Some(color));
    label
}

fn icon_button(symbol: &str, tip: &str, action: Sel, target: &AnyObject, mtm: MainThreadMarker) -> Retained<NSButton> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(symbol), Some(&NSString::from_str(tip)))
        .unwrap_or_else(NSImage::new);
    let button = unsafe { NSButton::buttonWithImage_target_action(&image, Some(target), Some(action), mtm) };
    button.setBordered(false);
    button.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
    button.setToolTip(Some(&NSString::from_str(tip)));
    button.setWantsLayer(true);
    if let Some(layer) = button.layer() {
        layer.setCornerRadius(7.0);
        layer.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(1.0, 0.08).CGColor()));
    }
    button
}
