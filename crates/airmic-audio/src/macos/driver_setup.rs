use crate::macos::coreaudio::enumerate_virtual_devices;
use crate::{DriverSetupStatus, VirtualAudioDevice};
use anyhow::{Result, bail};
use std::path::Path;
use std::process::Command;

pub fn check_driver_setup_status_from_devices(devices: &[VirtualAudioDevice]) -> DriverSetupStatus {
    let detected_names = devices
        .iter()
        .filter(|d| d.has_output())
        .map(|d| d.name.clone())
        .collect::<Vec<_>>();
    let homebrew_available = find_brew_path().is_some();
    DriverSetupStatus {
        platform: "macos".to_string(),
        has_virtual_driver: !detected_names.is_empty(),
        homebrew_available,
        auto_install_available: homebrew_available,
        recommended_driver_name: "BlackHole 2ch".to_string(),
        install_button_label: "1-Click Install BlackHole 2ch".to_string(),
        download_button_label: "Download .pkg".to_string(),
        detected_names,
    }
}

pub fn check_driver_setup_status() -> DriverSetupStatus {
    let devs = enumerate_virtual_devices();
    check_driver_setup_status_from_devices(&devs)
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
