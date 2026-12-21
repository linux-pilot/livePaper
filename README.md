<p align="center"><img src="assets/logo.png" width="160" alt="LivePaper logo"></p>

# LivePaper

A tiny macOS menu bar app, written in Rust, that plays a video (MP4, MOV or M4V)
as your desktop wallpaper. It also uses a still frame from that video as your
lock screen picture.

- **Apple Silicon, macOS 14 and later.** Built and tested on an M4 Pro running a newer macOS than 26, so macOS 26 (Tahoe) should work too; not tested on macOS 26 itself.
- **Lightweight:** ~500 KB binary, no Dock icon, no audio, and video decoding
  on the hardware media engine.

## Install

1. Download `LivePaper-<version>.dmg` from [Releases](https://github.com/linux-pilot/livePaper/releases/latest).
2. Open it and drag **LivePaper** to **Applications**.
3. Open LivePaper. It isn't signed with an Apple Developer ID yet, so the first time macOS
   says it "cannot verify" the app. Click **Done**, then go to **System Settings →
   Privacy & Security** and click **Open Anyway** next to LivePaper. This is needed only once.

### Updates

LivePaper checks GitHub for a newer release when it starts, and whenever you choose
**Check for Updates…** in its menu. If there is one, it asks first, then downloads
the DMG, replaces the app and relaunches. You don't need to go through the Gatekeeper step again.

## Build from source

```sh
brew install rust        # once
./bundle.sh              # builds dist/LivePaper.app
./bundle.sh --dmg        # also builds dist/LivePaper-<version>.dmg
open dist/LivePaper.app
```

On first launch the library drawer opens: choose your wallpaper folder there.
After that, use the menu bar icon to:

| Menu item | What it does |
|---|---|
| Library… (⌘L) | Open the library drawer (below). |
| Choose Video… (⌘O) | Pick a new video. This also updates the lock screen picture. |
| Pause / Resume (⌘P) | Freeze the wallpaper on the current frame. |
| Set Lock Screen from Video | Grab the frame again and set it as the desktop and lock screen picture. |
| Launch at Login | Start LivePaper when you log in (works only from `LivePaper.app`). |
| Check for Updates… | Look for a newer release on GitHub and install it. |
| Quit | Stops the video. Your normal desktop picture shows again. |

### The library drawer

A small dark panel that drops down from the menu bar icon:

- **📁 Folder button:** choose the folder that holds your wallpaper videos. Only videos directly inside it are shown; subfolders are not scanned.
- **↻ Refresh button:** check the folder again for videos you've added, removed or changed.
- **Thumbnails:** click one to make it the wallpaper (and the lock screen picture). The current one has an accent-coloured border.

It closes when you click anywhere else, and it doesn't take focus away from the app you're using, much like Spotlight.
Thumbnails are made once, in the background, and cached in `~/Library/Caches/LivePaper`.
The drawer is freed when it closes. It adds about 10 MB to LivePaper's memory the first time it opens, and no more after that.

### From Terminal or Shortcuts

Run the app's own binary with a flag to control the running LivePaper. This works well with Shortcuts' "Run Shell Script" action:

```sh
L=~/Applications/LivePaper.app/Contents/MacOS/livepaper
$L --library                   # open the library drawer
$L --folder ~/Movies/Walls     # set the wallpaper folder and open the drawer
$L --video ~/Movies/rain.mp4   # change video (also updates the lock screen)
$L --pause                     # or --resume
$L --lock-screen               # grab the lock screen frame again
$L --launch-at-login           # toggle
$L --update                    # install the latest release without asking
$L --version
```

## How it stays light

- **Hardware decoding.** AVFoundation decodes the video on Apple Silicon's
  media engine. One player feeds every display, so each frame is decoded once.
- **Plays only when visible.** It pauses when the desktop is fully covered by
  windows or a full-screen app, when the display sleeps, when the screen is
  locked, when you switch users, and in Low Power Mode.
- **Never keeps the display awake.** It doesn't stop your Mac from sleeping, and it plays no sound.
- **Native code only.** Plain AppKit through the `objc2` crates: no web view
  and no bundled runtime.

### Measured on an M4 Pro with a 3024×1964 display while playing

| Video | LivePaper CPU | LivePaper memory | macOS video decoder (separate process) |
|---|---|---|---|
| 4K HEVC | ~0.5 % | 17 MB | ~2 % CPU, ~180 MB |
| 4K H.264 | ~0.5 % | 20–23 MB | ~2–5 % CPU, ~175–185 MB |
| Native res HEVC (3024×1964) | ~0.5 % | 17 MB | ~1.5–3.5 % CPU, ~122 MB |
| 1080p HEVC | ~0.5 % | 17 MB | ~2–3 % CPU, ~46 MB |

CPU figures are percent of one core, as Activity Monitor shows them. The decoder's
memory holds the decoded video frames, so it depends on the video's resolution.
**For the lightest result, use an HEVC (H.265) video at or below your screen's resolution.**
To convert one:

```sh
ffmpeg -i input.mp4 -vf scale=2560:-2 -c:v hevc_videotoolbox -b:v 10M -tag:v hvc1 -an wallpaper.mp4
```

## Lock screen

macOS can't play video on the lock screen. On macOS 14 and later, the lock screen
shows your desktop picture. So LivePaper saves a frame from 1 second into the video to
`~/Library/Application Support/LivePaper/` and sets it as the desktop picture
on every display. You'll also see that frame in Mission Control and after you quit.

## Releasing a new version

1. Bump `version` in `Cargo.toml` (the app reads its version from there).
2. Run `./bundle.sh --dmg`.
3. Publish a release tagged `v<version>` with the DMG attached under the name `bundle.sh` gives it
   (`LivePaper-<version>.dmg`). The updater looks for exactly that tag and file name:

```sh
gh release create v1.0.1 dist/LivePaper-1.0.1.dmg --title "LivePaper 1.0.1" --notes "…"
```

Running copies of LivePaper find the new release through GitHub's latest-release API.

## Signing for Gatekeeper

`bundle.sh` signs the app ad hoc (`codesign --sign -`). That's why first-time users have to
click Open Anyway. To remove that step, sign the app with an Apple Developer ID and notarize it:

```sh
codesign --force --options runtime --sign "Developer ID Application: YOUR NAME" dist/LivePaper.app
ditto -c -k --keepParent dist/LivePaper.app LivePaper.zip
xcrun notarytool submit LivePaper.zip --keychain-profile YOUR_PROFILE --wait
xcrun stapler staple dist/LivePaper.app
```

## Code

- `src/main.rs`: the menu bar item, settings, and the logic that decides when to play or pause
- `src/wallpaper.rs`: the desktop-level windows and the looping video player
- `src/lockscreen.rs`: grabs a frame and sets it as the desktop and lock screen picture
- `src/drawer.rs`: the library drawer window
- `src/library.rs`: scans the wallpaper folder and makes and caches the thumbnails

Test the frame grab without changing your wallpaper:

```sh
LIVEPAPER_TEST_VIDEO=/path/to/clip.mp4 cargo test -- --nocapture
```

## License

[MIT](LICENSE)
