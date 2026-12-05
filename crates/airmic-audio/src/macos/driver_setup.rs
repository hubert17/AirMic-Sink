use crate::macos::coreaudio::enumerate_virtual_devices;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverSetupStatus {
    pub has_virtual_driver: bool,
    pub homebrew_available: bool,
    pub detected_names: Vec<String>,
}

pub fn check_driver_setup_status() -> DriverSetupStatus {
    let devs = enumerate_virtual_devices();
    let detected_names = devs.into_iter().map(|d| d.name).collect::<Vec<_>>();
    DriverSetupStatus {
        has_virtual_driver: !detected_names.is_empty(),
        homebrew_available: find_brew_path().is_some(),
        detected_names,
    }
}

pub fn find_brew_path() -> Option<&'static str> {
    const CANDIDATES: &[&str] = &["/opt/homebrew/bin/brew", "/usr/local/bin/brew"];
    CANDIDATES.iter().copied().find(|p| Path::new(p).exists())
}

pub fn install_blackhole_via_brew() -> Result<String> {
    let Some(brew) = find_brew_path() else {
        bail!("Homebrew was not found. Use the official BlackHole installer package instead.");
    };

    let output = Command::new(brew)
        .args(["install", "--cask", "blackhole-2ch"])
        .output()?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("brew install --cask blackhole-2ch failed: {}", stderr.trim());
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

pub const BLACKHOLE_DOWNLOAD_URL: &str = "https://existential.audio/blackhole/";
