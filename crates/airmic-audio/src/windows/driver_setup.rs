use crate::windows::wasapi::enumerate_virtual_devices;
use crate::{DriverSetupStatus, VirtualAudioDevice};
use anyhow::{Result, bail};

pub const VB_CABLE_DOWNLOAD_URL: &str = "https://vb-audio.com/Cable/";

pub fn check_driver_setup_status_from_devices(devices: &[VirtualAudioDevice]) -> DriverSetupStatus {
    let detected_names = devices
        .iter()
        .filter(|d| d.has_output())
        .map(|d| d.name.clone())
        .collect::<Vec<_>>();
    DriverSetupStatus {
        platform: "windows".to_string(),
        has_virtual_driver: !detected_names.is_empty(),
        homebrew_available: false,
        auto_install_available: false,
        recommended_driver_name: "VB-Cable".to_string(),
        install_button_label: String::new(),
        download_button_label: "Download VB-Cable".to_string(),
        detected_names,
    }
}

pub fn check_driver_setup_status() -> DriverSetupStatus {
    let devs = enumerate_virtual_devices();
    check_driver_setup_status_from_devices(&devs)
}

pub fn install_virtual_driver() -> Result<String> {
    bail!(
        "VB-Cable is not distributed via winget. Download the official ZIP from {VB_CABLE_DOWNLOAD_URL}, extract it, and run VBCABLE_Setup_x64.exe (or VBCABLE_Setup.exe) as Administrator."
    )
}
