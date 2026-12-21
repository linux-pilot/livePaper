//! LivePaper: a menu bar app that plays a video as the desktop wallpaper and
//! uses a still frame of it for the lock screen.

mod drawer;
mod library;
mod lockscreen;
mod updater;
mod wallpaper;

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAlert, NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSApplicationDidChangeScreenParametersNotification, NSControlStateValueOff,
    NSControlStateValueOn, NSImage, NSMenu, NSMenuItem, NSModalResponseOK, NSOpenPanel,
    NSStatusBar, NSStatusItem, NSVariableStatusItemLength, NSWindowDidChangeOcclusionStateNotification,
    NSWorkspace, NSWorkspaceScreensDidSleepNotification, NSWorkspaceScreensDidWakeNotification,
    NSWorkspaceSessionDidBecomeActiveNotification, NSWorkspaceSessionDidResignActiveNotification,
    NSAlertFirstButtonReturn, NSControl, NSWindowDelegate,
};
use objc2_foundation::{
    ns_string, MainThreadMarker, NSArray, NSBundle, NSDistributedNotificationCenter, NSNotification,
    NSNotificationCenter, NSNotificationName, NSObject, NSObjectProtocol, NSOperationQueue,
    NSProcessInfo, NSProcessInfoPowerStateDidChangeNotification, NSString, NSUserDefaults,
};
use objc2_service_management::{SMAppService, SMAppServiceStatus};
use objc2_uniform_type_identifiers::UTType;

use wallpaper::Wallpaper;

const VIDEO_KEY: &str = "videoPath";
const FOLDER_KEY: &str = "folderPath";
const COMMAND: &str = "com.livepaper.app.command";

const USAGE: &str = "usage: livepaper [--library | --folder <dir> | --video <file> | --pause | --resume | --lock-screen | --launch-at-login | --update | --version]
With no arguments, starts the app. With one, sends the command to the running app.";

/// Turn command-line arguments into a command for the running app.
fn command_from_args(args: &[String]) -> Result<Option<String>, String> {
    let command = match args {
        [] => return Ok(None),
        [flag] if flag == "--pause" => "pause".into(),
        [flag] if flag == "--resume" => "resume".into(),
        [flag] if flag == "--lock-screen" => "lock-screen".into(),
        [flag] if flag == "--launch-at-login" => "launch-at-login".into(),
        [flag] if flag == "--library" => "library".into(),
        [flag] if flag == "--update" => "update".into(),
        [flag, dir] if flag == "--folder" => {
            let dir = std::fs::canonicalize(dir).map_err(|e| format!("{dir}: {e}"))?;
            format!("folder:{}", dir.display())
        }
        [flag, path] if flag == "--video" => {
            let path = std::fs::canonicalize(path).map_err(|e| format!("{path}: {e}"))?;
            format!("video:{}", path.display())
        }
        _ => return Err(USAGE.into()),
    };
    Ok(Some(command))
}

/// Reasons playback is held, besides the wallpaper being covered.
#[derive(Default, Clone, Copy)]
struct Holds {
    user_paused: bool,
    screens_asleep: bool,
    session_inactive: bool,
    screen_locked: bool,
}

#[derive(Default)]
struct Ivars {
    status_item: OnceCell<Retained<NSStatusItem>>,
    now_playing: OnceCell<Retained<NSMenuItem>>,
    pause_item: OnceCell<Retained<NSMenuItem>>,
    login_item: OnceCell<Retained<NSMenuItem>>,
    wallpaper: RefCell<Option<Wallpaper>>,
    holds: Cell<Holds>,
    /// Open only while the library drawer is on screen.
    drawer: RefCell<Option<drawer::Drawer>>,
    /// Videos in the wallpaper folder, in the order the drawer shows them.
    library: RefCell<Vec<PathBuf>>,
    /// The folder picker takes focus from the drawer; don't close it then.
    picking_folder: Cell<bool>,
    update_item: OnceCell<Retained<NSMenuItem>>,
    /// A check or install is running; don't start another.
    updating: Cell<bool>,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            self.build_menu();
            self.observe_system();
            self.check_for_updates(false, false);
            match saved_video().filter(|p| Path::new(p).exists()) {
                Some(path) => self.set_video(&path, false),
                None => self.show_drawer(),
            }
        }
    }

    unsafe impl NSWindowDelegate for Delegate {
        /// The drawer closes when you click anywhere else, like a menu.
        #[unsafe(method(windowDidResignKey:))]
        fn window_did_resign_key(&self, _notification: &NSNotification) {
            if !self.ivars().picking_folder.get() {
                self.close_drawer();
            }
        }
    }

    impl Delegate {
        #[unsafe(method(chooseVideo:))]
        fn choose_video(&self, _sender: Option<&AnyObject>) {
            self.pick_video();
        }

        #[unsafe(method(openLibrary:))]
        fn open_library(&self, _sender: Option<&AnyObject>) {
            self.show_drawer();
        }

        #[unsafe(method(chooseFolder:))]
        fn choose_folder(&self, _sender: Option<&AnyObject>) {
            self.pick_folder();
        }

        #[unsafe(method(refreshLibrary:))]
        fn refresh_library_clicked(&self, _sender: Option<&AnyObject>) {
            self.refresh_library();
        }

        #[unsafe(method(pickWallpaper:))]
        fn pick_wallpaper(&self, sender: Option<&AnyObject>) {
            let Some(index) = sender.and_then(|s| s.downcast_ref::<NSControl>()).map(|c| c.tag()) else { return };
            let video = self.ivars().library.borrow().get(index as usize).cloned();
            if let Some(video) = video {
                self.set_video(&video.to_string_lossy(), true);
            }
        }

        #[unsafe(method(checkForUpdates:))]
        fn check_for_updates_clicked(&self, _sender: Option<&AnyObject>) {
            self.check_for_updates(true, false);
        }

        #[unsafe(method(togglePause:))]
        fn toggle_pause(&self, _sender: Option<&AnyObject>) {
            self.set_user_paused(!self.ivars().holds.get().user_paused);
        }

        #[unsafe(method(refreshLockScreen:))]
        fn refresh_lock_screen(&self, _sender: Option<&AnyObject>) {
            self.lock_screen_from_saved_video();
        }

        #[unsafe(method(toggleLaunchAtLogin:))]
        fn toggle_launch_at_login(&self, _sender: Option<&AnyObject>) {
            self.toggle_login_item();
        }
    }
);

impl Delegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars::default());
        unsafe { msg_send![super(this), init] }
    }

    fn pick_video(&self) {
        let mtm = self.mtm();
        NSApplication::sharedApplication(mtm).activate();
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(false);
        panel.setAllowsMultipleSelection(false);
        panel.setMessage(Some(ns_string!("Choose a video (MP4, MOV, M4V) for your wallpaper")));
        if let Some(movie) = UTType::typeWithIdentifier(ns_string!("public.movie")) {
            panel.setAllowedContentTypes(&NSArray::from_retained_slice(&[movie]));
        }
        if panel.runModal() != NSModalResponseOK {
            return;
        }
        if let Some(path) = panel.URL().and_then(|url| url.path()) {
            self.set_video(&path.to_string(), true);
        }
    }

    fn show_drawer(&self) {
        let mtm = self.mtm();
        if self.ivars().drawer.borrow().is_none() {
            let target: &AnyObject = self;
            let drawer = drawer::Drawer::new(target, ProtocolObject::from_ref(self), mtm);
            *self.ivars().drawer.borrow_mut() = Some(drawer);
        }
        self.refresh_library();
        let anchor = self
            .ivars()
            .status_item
            .get()
            .and_then(|item| item.button(mtm))
            .and_then(|button| button.window())
            .map(|window| window.frame());
        if let Some(drawer) = self.ivars().drawer.borrow().as_ref() {
            drawer.show(anchor, mtm);
        }
    }

    fn close_drawer(&self) {
        let Some(drawer) = self.ivars().drawer.borrow_mut().take() else { return };
        drawer.hide();
        // AppKit is still inside a callback for this window; free it a moment later.
        let drawer = Cell::new(Some(drawer));
        let block = RcBlock::new(move || drop(drawer.take()));
        unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&block) };
    }

    /// Rescan the folder, show what is there now, and make any missing
    /// thumbnails in the background.
    fn refresh_library(&self) {
        let videos = saved_folder().map(|f| library::scan(Path::new(&f))).unwrap_or_default();
        *self.ivars().library.borrow_mut() = videos.clone();
        self.populate_drawer();
        std::thread::spawn(move || {
            if library::update_thumbnails(&videos) {
                on_main(|d| d.populate_drawer());
            }
        });
    }

    fn populate_drawer(&self) {
        let drawer = self.ivars().drawer.borrow();
        let Some(drawer) = drawer.as_ref() else { return };
        let folder = saved_folder();
        let current = saved_video();
        let target: &AnyObject = self;
        drawer.populate(
            folder.as_deref().map(Path::new),
            &self.ivars().library.borrow(),
            current.as_deref().map(Path::new),
            target,
            self.mtm(),
        );
    }

    fn pick_folder(&self) {
        let mtm = self.mtm();
        NSApplication::sharedApplication(mtm).activate();
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(false);
        panel.setCanChooseDirectories(true);
        panel.setAllowsMultipleSelection(false);
        panel.setPrompt(Some(ns_string!("Use Folder")));
        panel.setMessage(Some(ns_string!("Choose the folder that holds your wallpaper videos")));
        self.ivars().picking_folder.set(true);
        let chosen = panel.runModal() == NSModalResponseOK;
        self.ivars().picking_folder.set(false);
        if chosen {
            if let Some(path) = panel.URL().and_then(|url| url.path()) {
                self.set_folder(&path.to_string());
                return;
            }
        }
        self.show_drawer();
    }

    fn set_folder(&self, path: &str) {
        let value: &AnyObject = &NSString::from_str(path);
        unsafe { NSUserDefaults::standardUserDefaults().setObject_forKey(Some(value), &NSString::from_str(FOLDER_KEY)) };
        self.show_drawer();
    }

    fn set_user_paused(&self, paused: bool) {
        self.hold(|h| h.user_paused = paused);
        if let Some(item) = self.ivars().pause_item.get() {
            item.setTitle(if paused { ns_string!("Resume") } else { ns_string!("Pause") });
        }
        self.update_playback();
    }

    fn lock_screen_from_saved_video(&self) {
        if let Some(path) = saved_video() {
            self.apply_lock_screen(&path);
        }
    }

    fn toggle_login_item(&self) {
        let service = unsafe { SMAppService::mainAppService() };
        let result = unsafe {
            if service.status() == SMAppServiceStatus::Enabled {
                service.unregisterAndReturnError()
            } else {
                service.registerAndReturnError()
            }
        };
        if let Err(e) = result {
            self.alert(
                "Couldn't change Launch at Login",
                &format!("{}\n\nRun LivePaper from LivePaper.app (not `cargo run`) to use this.", e.localizedDescription()),
            );
        } else if unsafe { service.status() } == SMAppServiceStatus::RequiresApproval {
            unsafe { SMAppService::openSystemSettingsLoginItems() };
        }
        self.refresh_login_item();
    }

    /// Commands sent by `livepaper --pause` etc. from a second process.
    fn handle_command(&self, notification: &NSNotification) {
        let Some(command) = notification.object().and_then(|o| o.downcast::<NSString>().ok()) else { return };
        let command = command.to_string();
        match command.as_str() {
            "pause" => self.set_user_paused(true),
            "resume" => self.set_user_paused(false),
            "lock-screen" => self.lock_screen_from_saved_video(),
            "launch-at-login" => self.toggle_login_item(),
            "library" => self.show_drawer(),
            "update" => self.check_for_updates(true, true),
            _ => {
                if let Some(path) = command.strip_prefix("video:") {
                    self.set_video(path, true);
                } else if let Some(dir) = command.strip_prefix("folder:") {
                    self.set_folder(dir);
                }
            }
        }
    }

    fn build_menu(&self) {
        let mtm = self.mtm();
        let status_item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        if let Some(button) = status_item.button(mtm) {
            match NSImage::imageWithSystemSymbolName_accessibilityDescription(
                ns_string!("play.rectangle.on.rectangle"),
                Some(ns_string!("LivePaper")),
            ) {
                Some(image) => {
                    image.setTemplate(true);
                    button.setImage(Some(&image));
                }
                None => button.setTitle(ns_string!("LivePaper")),
            }
        }

        let menu = NSMenu::new(mtm);
        let now_playing = self.add_item(&menu, "No video selected", None, "");
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        self.add_item(&menu, "Library…", Some(sel!(openLibrary:)), "l");
        self.add_item(&menu, "Choose Video…", Some(sel!(chooseVideo:)), "o");
        let pause_item = self.add_item(&menu, "Pause", Some(sel!(togglePause:)), "p");
        self.add_item(&menu, "Set Lock Screen from Video", Some(sel!(refreshLockScreen:)), "");
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let login_item = self.add_item(&menu, "Launch at Login", Some(sel!(toggleLaunchAtLogin:)), "");
        let update_item = self.add_item(&menu, "Check for Updates…", Some(sel!(checkForUpdates:)), "");
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let quit = self.add_item(&menu, "Quit LivePaper", Some(sel!(terminate:)), "q");
        let app: &AnyObject = &NSApplication::sharedApplication(mtm);
        unsafe { quit.setTarget(Some(app)) };
        status_item.setMenu(Some(&menu));

        let ivars = self.ivars();
        let _ = ivars.status_item.set(status_item);
        let _ = ivars.now_playing.set(now_playing);
        let _ = ivars.pause_item.set(pause_item);
        let _ = ivars.login_item.set(login_item);
        let _ = ivars.update_item.set(update_item);
        self.refresh_login_item();
    }

    fn add_item(&self, menu: &NSMenu, title: &str, action: Option<Sel>, key: &str) -> Retained<NSMenuItem> {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(self.mtm()),
                &NSString::from_str(title),
                action,
                &NSString::from_str(key),
            )
        };
        let target: &AnyObject = self;
        unsafe { item.setTarget(Some(target)) };
        menu.addItem(&item);
        item
    }

    /// Every event that can change whether the wallpaper should be playing.
    fn observe_system(&self) {
        let default_center = NSNotificationCenter::defaultCenter();
        let workspace_center = NSWorkspace::sharedWorkspace().notificationCenter();
        let distributed: Retained<NSNotificationCenter> =
            Retained::into_super(NSDistributedNotificationCenter::defaultCenter());

        unsafe {
            self.on(&default_center, NSWindowDidChangeOcclusionStateNotification, |_, _| {});
            self.on(&default_center, NSProcessInfoPowerStateDidChangeNotification, |_, _| {});
            self.on(&default_center, NSApplicationDidChangeScreenParametersNotification, |d, _| {
                if let Ok(mut wallpaper) = d.ivars().wallpaper.try_borrow_mut() {
                    if let Some(wallpaper) = wallpaper.as_mut() {
                        wallpaper.rebuild_windows(d.mtm());
                    }
                }
            });
            self.on(&workspace_center, NSWorkspaceScreensDidSleepNotification, |d, _| d.hold(|h| h.screens_asleep = true));
            self.on(&workspace_center, NSWorkspaceScreensDidWakeNotification, |d, _| d.hold(|h| h.screens_asleep = false));
            self.on(&workspace_center, NSWorkspaceSessionDidResignActiveNotification, |d, _| d.hold(|h| h.session_inactive = true));
            self.on(&workspace_center, NSWorkspaceSessionDidBecomeActiveNotification, |d, _| d.hold(|h| h.session_inactive = false));
        }
        self.on(&distributed, ns_string!("com.apple.screenIsLocked"), |d, _| d.hold(|h| h.screen_locked = true));
        self.on(&distributed, ns_string!("com.apple.screenIsUnlocked"), |d, _| d.hold(|h| h.screen_locked = false));
        self.on(&distributed, ns_string!(COMMAND), |d, n| d.handle_command(n));
    }

    /// Run `f` on the main queue whenever `name` is posted, then re-check playback.
    fn on(&self, center: &NSNotificationCenter, name: &NSNotificationName, f: impl Fn(&Delegate, &NSNotification) + 'static) {
        let this = self.retain();
        let block = RcBlock::new(move |notification: NonNull<NSNotification>| {
            f(&this, unsafe { notification.as_ref() });
            this.update_playback();
        });
        // The center keeps the observer registered for the life of the app.
        let _token: Retained<ProtocolObject<dyn NSObjectProtocol>> = unsafe {
            center.addObserverForName_object_queue_usingBlock(Some(name), None, Some(&NSOperationQueue::mainQueue()), &block)
        };
    }

    fn hold(&self, change: impl FnOnce(&mut Holds)) {
        let mut holds = self.ivars().holds.get();
        change(&mut holds);
        self.ivars().holds.set(holds);
    }

    /// Play only when someone could actually see it.
    fn update_playback(&self) {
        let holds = self.ivars().holds.get();
        let low_power = NSProcessInfo::processInfo().isLowPowerModeEnabled();
        let Ok(mut wallpaper) = self.ivars().wallpaper.try_borrow_mut() else { return };
        if let Some(wallpaper) = wallpaper.as_mut() {
            let play = !holds.user_paused
                && !holds.screens_asleep
                && !holds.session_inactive
                && !holds.screen_locked
                && !low_power
                && wallpaper.is_visible();
            wallpaper.set_playing(play);
        }
    }

    fn set_video(&self, path: &str, update_lock_screen: bool) {
        let mtm = self.mtm();
        // Free the old decoder and windows before making new ones.
        drop(self.ivars().wallpaper.replace(None));
        let wallpaper = Wallpaper::new(path, mtm);
        // Start playing; the first occlusion update pauses it if it is hidden.
        let mut wallpaper = wallpaper;
        wallpaper.set_playing(!self.ivars().holds.get().user_paused);
        self.ivars().wallpaper.replace(Some(wallpaper));

        let defaults = NSUserDefaults::standardUserDefaults();
        let value: &AnyObject = &NSString::from_str(path);
        unsafe { defaults.setObject_forKey(Some(value), &NSString::from_str(VIDEO_KEY)) };

        if let Some(item) = self.ivars().now_playing.get() {
            let name = Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            item.setTitle(&NSString::from_str(&format!("Playing: {name}")));
        }
        if update_lock_screen {
            self.apply_lock_screen(path);
        }
        self.populate_drawer();
    }

    /// Grab and save the frame off the main thread (it takes a moment for
    /// big videos), then set it on the main thread.
    fn apply_lock_screen(&self, path: &str) {
        let path = path.to_string();
        std::thread::spawn(move || {
            let frame = lockscreen::extract_frame(&path);
            on_main(move |d| {
                let result = frame.clone().and_then(|image| lockscreen::set_desktop_picture(&image, d.mtm()));
                if let Err(e) = result {
                    d.alert("Couldn't set the lock screen picture", &e);
                }
            });
        });
    }

    /// Ask GitHub for the latest release. `interactive` (the menu item) reports
    /// "up to date" and errors and offers to install. The silent check at launch
    /// only renames the menu item: a background app's alert would open behind
    /// whatever you are using and block LivePaper until answered.
    fn check_for_updates(&self, interactive: bool, install_without_asking: bool) {
        if self.ivars().updating.replace(true) {
            return;
        }
        std::thread::spawn(move || {
            let result = updater::latest();
            on_main(move |d| {
                d.ivars().updating.set(false);
                match result.clone() {
                    Err(e) if interactive => d.alert("Couldn't check for updates", &e),
                    Ok(release) if !release.is_newer() && interactive => d.alert(
                        "You're up to date",
                        &format!("LivePaper {} is the latest version.", updater::CURRENT),
                    ),
                    Ok(release) if release.is_newer() => {
                        if install_without_asking || (interactive && d.ask_to_install(&release)) {
                            d.install_update(release);
                        } else if let Some(item) = d.ivars().update_item.get() {
                            let version = release.version.trim_start_matches('v');
                            item.setTitle(&NSString::from_str(&format!("Update to {version}…")));
                        }
                    }
                    _ => {}
                }
            });
        });
    }

    fn ask_to_install(&self, release: &updater::Release) -> bool {
        let mtm = self.mtm();
        NSApplication::sharedApplication(mtm).activate();
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(&format!(
            "LivePaper {} is available",
            release.version.trim_start_matches('v')
        )));
        alert.setInformativeText(&NSString::from_str(&format!(
            "You have {}. LivePaper will download the update from GitHub, install it and relaunch.",
            updater::CURRENT
        )));
        alert.addButtonWithTitle(ns_string!("Install and Relaunch"));
        alert.addButtonWithTitle(ns_string!("Later"));
        alert.runModal() == NSAlertFirstButtonReturn
    }

    fn install_update(&self, release: updater::Release) {
        if self.ivars().updating.replace(true) {
            return;
        }
        if let Some(item) = self.ivars().update_item.get() {
            item.setTitle(ns_string!("Installing Update…"));
        }
        let app = PathBuf::from(NSBundle::mainBundle().bundlePath().to_string());
        std::thread::spawn(move || {
            let result = updater::install(&release, &app);
            on_main(move |d| match result.clone() {
                Ok(()) => {
                    updater::relaunch_after_exit(&app);
                    NSApplication::sharedApplication(d.mtm()).terminate(None);
                }
                Err(e) => {
                    d.ivars().updating.set(false);
                    if let Some(item) = d.ivars().update_item.get() {
                        item.setTitle(ns_string!("Check for Updates…"));
                    }
                    d.alert("Couldn't install the update", &e);
                }
            });
        });
    }

    fn refresh_login_item(&self) {
        if let Some(item) = self.ivars().login_item.get() {
            let enabled = unsafe { SMAppService::mainAppService().status() } == SMAppServiceStatus::Enabled;
            item.setState(if enabled { NSControlStateValueOn } else { NSControlStateValueOff });
        }
    }

    fn alert(&self, title: &str, message: &str) {
        let mtm = self.mtm();
        NSApplication::sharedApplication(mtm).activate();
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(title));
        alert.setInformativeText(&NSString::from_str(message));
        alert.runModal();
    }
}

/// Run `f` with the app delegate on the main thread. Call from any thread.
fn on_main(f: impl Fn(&Delegate) + Send + 'static) {
    let block = RcBlock::new(move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        if let Some(delegate) = NSApplication::sharedApplication(mtm).delegate() {
            // The only app delegate is a `Delegate`; see `main`.
            let delegate: Retained<Delegate> = unsafe { Retained::cast_unchecked(delegate) };
            f(&delegate);
        }
    });
    unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&block) };
}

fn saved_folder() -> Option<String> {
    NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str(FOLDER_KEY))
        .map(|s| s.to_string())
}

fn saved_video() -> Option<String> {
    NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str(VIDEO_KEY))
        .map(|s| s.to_string())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args == ["--version"] {
        println!("LivePaper {}", updater::CURRENT);
        return;
    }
    match command_from_args(&args) {
        Ok(None) => {}
        Ok(Some(command)) => {
            unsafe {
                NSDistributedNotificationCenter::defaultCenter().postNotificationName_object_userInfo_deliverImmediately(
                    &NSString::from_str(COMMAND),
                    Some(&NSString::from_str(&command)),
                    None,
                    true,
                );
            }
            return;
        }
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    }

    let mtm = MainThreadMarker::new().expect("must run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    // Menu bar only: no Dock icon, no app switcher entry.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let delegate = Delegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}
