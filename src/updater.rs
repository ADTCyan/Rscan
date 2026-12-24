use serde::Deserialize;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc;
use std::thread;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const GITHUB_RELEASES_API: &str = "https://api.github.com/repos/ADTCyan/Rscan/releases/latest";

#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub tag_name: String,
    pub html_url: String,
    pub installer_name: Option<String>,
    pub installer_url: Option<String>,
}

pub enum UpdateEvent {
    UpToDate,
    Available(UpdateInfo),
    CheckFailed(String),
    DownloadFinished(PathBuf),
    DownloadFailed(String),
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

pub struct UpdaterClient {
    rx: mpsc::Receiver<UpdateEvent>,
    tx: mpsc::Sender<UpdateEvent>,
    repaint_ctx: eframe::egui::Context,
}

impl UpdaterClient {
    pub fn new(repaint_ctx: eframe::egui::Context) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            rx,
            tx,
            repaint_ctx,
        }
    }

    pub fn check_for_updates(&self) {
        let tx = self.tx.clone();
        let ctx = self.repaint_ctx.clone();
        thread::Builder::new()
            .name("rscan-update-check".to_string())
            .spawn(move || {
                let evt = match fetch_latest_release() {
                    Ok(Some(info)) => UpdateEvent::Available(info),
                    Ok(None) => UpdateEvent::UpToDate,
                    Err(e) => UpdateEvent::CheckFailed(e),
                };
                let _ = tx.send(evt);
                ctx.request_repaint();
            })
            .ok();
    }

    pub fn download_installer(&self, info: UpdateInfo) {
        let tx = self.tx.clone();
        let ctx = self.repaint_ctx.clone();
        thread::Builder::new()
            .name("rscan-update-dl".to_string())
            .spawn(move || {
                let evt = match download_release_installer(&info) {
                    Ok(path) => UpdateEvent::DownloadFinished(path),
                    Err(e) => UpdateEvent::DownloadFailed(e),
                };
                let _ = tx.send(evt);
                ctx.request_repaint();
            })
            .ok();
    }

    pub fn try_recv(&self) -> Option<UpdateEvent> {
        self.rx.try_recv().ok()
    }
}

fn fetch_latest_release() -> Result<Option<UpdateInfo>, String> {
    let mut cmd = Command::new("curl.exe");
    cmd.args([
        "-fsSL",
        "--max-time",
        "8",
        "-H",
        "Accept: application/vnd.github+json",
        "-H",
        "User-Agent: Rscan-Updater",
        GITHUB_RELEASES_API,
    ]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let output = cmd
        .output()
        .map_err(|e| format!("Impossible d'exécuter curl.exe : {e}"))?;

    if !output.status.success() {
        return Err("Impossible de contacter GitHub pour vérifier les mises à jour.".to_string());
    }

    let release: GhRelease = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("Réponse GitHub invalide : {e}"))?;

    let current = env!("CARGO_PKG_VERSION");
    if is_newer_version(&release.tag_name, current) {
        let exe_asset = release
            .assets
            .into_iter()
            .find(|a| a.name.to_ascii_lowercase().ends_with(".exe"));

        Ok(Some(UpdateInfo {
            tag_name: release.tag_name,
            html_url: release.html_url,
            installer_name: exe_asset.as_ref().map(|a| a.name.clone()),
            installer_url: exe_asset.map(|a| a.browser_download_url),
        }))
    } else {
        Ok(None)
    }
}

fn download_release_installer(info: &UpdateInfo) -> Result<PathBuf, String> {
    let url = info
        .installer_url
        .as_deref()
        .ok_or_else(|| "Aucun installateur .exe trouvé dans cette release GitHub.".to_string())?;
    let file_name = info
        .installer_name
        .as_deref()
        .unwrap_or("Rscan-Setup.exe");

    let dir = std::env::temp_dir().join("Rscan_update");
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Impossible de créer le dossier temporaire : {e}"))?;
    let dest = dir.join(file_name);

    let mut cmd = Command::new("curl.exe");
    cmd.args([
        "-fL",
        "--max-time",
        "120",
        "-H",
        "User-Agent: Rscan-Updater",
        "-o",
        dest.to_str().unwrap_or("Rscan-Setup.exe"),
        url,
    ]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let status = cmd
        .status()
        .map_err(|e| format!("Échec du téléchargement : {e}"))?;

    if !status.success() || !dest.exists() {
        return Err("Le téléchargement de la mise à jour a échoué.".to_string());
    }

    Ok(dest)
}

fn normalize_version_str(raw: &str) -> String {
    raw.trim().trim_start_matches(['v', 'V']).to_string()
}

fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let clean = normalize_version_str(raw);
    let core = clean.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    Some((major, minor, patch))
}

fn is_newer_version(remote_tag: &str, current: &str) -> bool {
    match (parse_semver(remote_tag), parse_semver(current)) {
        (Some(r), Some(c)) => r > c,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_works() {
        assert!(is_newer_version("v0.2.1", "0.2.0"));
        assert!(is_newer_version("v1.0.0", "0.9.9"));
        assert!(!is_newer_version("v0.2.1", "0.2.1"));
        assert!(!is_newer_version("v0.1.9", "0.2.0"));
        assert!(is_newer_version("0.2.2-beta", "0.2.1"));
    }
}
