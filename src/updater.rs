//! Updates from GitHub releases: read the latest release, and if it is newer,
//! download its DMG and swap the app in place. Uses the system's `curl` and
//! `hdiutil` so the app carries no HTTP or TLS code of its own.
//! Everything here blocks, so call it off the main thread.

use std::path::{Path, PathBuf};
use std::process::Command;

pub const REPO: &str = "linux-pilot/livePaper";
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
const BUNDLE_ID: &str = "com.livepaper.app";

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub dmg_url: String,
}

impl Release {
    pub fn is_newer(&self) -> bool {
        parse_version(&self.version) > parse_version(CURRENT)
    }
}

/// "v1.2.3" or "1.2.3" -> (1, 2, 3). Missing or odd parts count as 0.
fn parse_version(v: &str) -> (u64, u64, u64) {
    let mut parts = v.trim().trim_start_matches('v').split('.').map(|p| {
        p.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0)
    });
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

/// Every string value of `"key": "…"` in a JSON document. Enough for the two
/// plain fields we need from GitHub without a JSON library.
fn json_strings(json: &str, key: &str) -> Vec<String> {
    let needle = format!("\"{key}\"");
    let mut found = Vec::new();
    let mut rest = json;
    while let Some(at) = rest.find(&needle) {
        rest = &rest[at + needle.len()..];
        let after = rest.trim_start();
        let Some(after) = after.strip_prefix(':') else { continue };
        let Some(value) = after.trim_start().strip_prefix('"') else { continue };
        if let Some(end) = value.find('"') {
            found.push(value[..end].to_string());
        }
    }
    found
}

fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new("/usr/bin/curl")
        .args(["-fsSL", "--max-time", "300", "-H", "User-Agent: LivePaper"])
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("Download failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(out.stdout)
}

pub fn latest() -> Result<Release, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let body = curl(&["--max-time", "20", "-H", "Accept: application/vnd.github+json", &url])
        .map_err(|_| "Couldn't reach GitHub. Check your internet connection.".to_string())?;
    let body = String::from_utf8_lossy(&body);
    let version = json_strings(&body, "tag_name").into_iter().next().ok_or("No release found.")?;
    let dmg_url = json_strings(&body, "browser_download_url")
        .into_iter()
        .find(|u| u.ends_with(".dmg"))
        .ok_or("The latest release has no DMG attached.")?;
    Ok(Release { version, dmg_url })
}

fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program).args(args).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("{program} failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Download `release` and replace the app at `app` (the running bundle).
pub fn install(release: &Release, app: &Path) -> Result<(), String> {
    if app.extension().and_then(|e| e.to_str()) != Some("app") {
        return Err("Updates work only when LivePaper runs from LivePaper.app.".into());
    }
    let work = std::env::temp_dir().join(format!("livepaper-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let result = install_from(release, app, &work);
    let _ = std::fs::remove_dir_all(&work);
    result
}

fn install_from(release: &Release, app: &Path, work: &Path) -> Result<(), String> {
    let dmg = work.join("LivePaper.dmg");
    let mount = work.join("mount");
    let dmg_s = dmg.to_string_lossy().into_owned();
    let mount_s = mount.to_string_lossy().into_owned();

    curl(&["-o", &dmg_s, &release.dmg_url])?;
    run("/usr/bin/hdiutil", &["attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint", &mount_s, &dmg_s])?;
    let copied = copy_app_out(&mount, work);
    let _ = run("/usr/bin/hdiutil", &["detach", "-force", &mount_s]);
    let new_app = copied?;

    // Swap: current -> .old, new -> current, then drop .old. The running
    // process keeps its already-open binary, so this is safe while running.
    let old = app.with_extension("app.old");
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(app, &old).map_err(|e| format!("Couldn't replace {}: {e}", app.display()))?;
    if let Err(e) = run("/usr/bin/ditto", &[&new_app.to_string_lossy(), &app.to_string_lossy()]) {
        let _ = std::fs::rename(&old, app);
        return Err(e);
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

/// Copy LivePaper.app off the mounted DMG after checking it is really ours.
fn copy_app_out(mount: &Path, work: &Path) -> Result<PathBuf, String> {
    let source = mount.join("LivePaper.app");
    let id = run("/usr/bin/defaults", &["read", &source.join("Contents/Info").to_string_lossy(), "CFBundleIdentifier"])
        .map_err(|_| "The downloaded DMG doesn't contain LivePaper.app.".to_string())?;
    if id != BUNDLE_ID {
        return Err(format!("The downloaded app has the wrong identifier ({id})."));
    }
    let target = work.join("LivePaper.app");
    run("/usr/bin/ditto", &[&source.to_string_lossy(), &target.to_string_lossy()])?;
    let _ = run("/usr/bin/xattr", &["-dr", "com.apple.quarantine", &target.to_string_lossy()]);
    Ok(target)
}

/// Start the app at `app` again once this process has quit.
pub fn relaunch_after_exit(app: &Path) {
    let _ = Command::new("/bin/sh")
        .args(["-c", "sleep 1; /usr/bin/open \"$0\"", &app.to_string_lossy()])
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_numerically() {
        assert!(parse_version("v1.10.0") > parse_version("1.9.9"));
        assert!(parse_version("v1.0.1") > parse_version("1.0.0"));
        assert_eq!(parse_version("v1.0.0"), parse_version("1.0"));
    }

    #[test]
    fn reads_release_fields() {
        let json = r#"{"tag_name": "v1.2.0", "assets": [
            {"browser_download_url": "https://x/notes.txt"},
            {"browser_download_url":"https://x/LivePaper-1.2.0.dmg"}]}"#;
        assert_eq!(json_strings(json, "tag_name"), ["v1.2.0"]);
        assert_eq!(json_strings(json, "browser_download_url")[1], "https://x/LivePaper-1.2.0.dmg");
    }
}
