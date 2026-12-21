use crate::{
    AudioInputPermissionStatus, AudioRuntimeControls, AudioSink, AudioSource, DriverSetupStatus,
    RoutingSelection, VirtualAudioDevice,
};
use anyhow::Result;
use std::ffi::c_void;
use std::sync::Arc;

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use crate::macos::{coreaudio, driver_setup, permissions, qos};

    pub use coreaudio::DeviceChangeWatcher;
    pub use qos::{AudioThreadQosGuard, LatencyActivityGuard};

    pub fn audio_input_permission_status() -> AudioInputPermissionStatus {
        permissions::audio_input_permission_status()
    }

    pub fn request_audio_input_permission() -> AudioInputPermissionStatus {
        permissions::request_audio_input_permission()
    }

    pub fn create_virtual_sink(controls: Arc<AudioRuntimeControls>) -> Box<dyn AudioSink> {
        Box::new(coreaudio::CoreAudioVirtualSink::new(controls))
    }

    pub fn create_virtual_source(controls: Arc<AudioRuntimeControls>) -> Box<dyn AudioSource> {
        Box::new(coreaudio::CoreAudioVirtualSource::new(controls))
    }

    pub fn enumerate_virtual_devices() -> Vec<VirtualAudioDevice> {
        coreaudio::enumerate_virtual_devices()
    }

    pub fn select_default_routing(devices: &[VirtualAudioDevice]) -> RoutingSelection {
        coreaudio::select_default_routing(devices)
    }

    pub fn sanitize_routing_selection(
        devices: &[VirtualAudioDevice],
        desired_output_uid: Option<&str>,
        desired_input_uid: Option<&str>,
    ) -> RoutingSelection {
        coreaudio::sanitize_routing_selection(devices, desired_output_uid, desired_input_uid)
    }

    pub fn check_driver_setup_status_from_devices(
        devices: &[VirtualAudioDevice],
    ) -> DriverSetupStatus {
        driver_setup::check_driver_setup_status_from_devices(devices)
    }

    pub fn check_driver_setup_status() -> DriverSetupStatus {
        driver_setup::check_driver_setup_status()
    }

    pub fn install_virtual_driver() -> Result<String> {
        driver_setup::install_blackhole_via_brew()
    }

    pub fn virtual_driver_download_url() -> &'static str {
        driver_setup::BLACKHOLE_DOWNLOAD_URL
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use super::*;
    use crate::windows::{driver_setup, qos, wasapi};

    pub use qos::{AudioThreadQosGuard, LatencyActivityGuard};
    pub use wasapi::DeviceChangeWatcher;

    pub fn audio_input_permission_status() -> AudioInputPermissionStatus {
        AudioInputPermissionStatus::Authorized
    }

    pub fn request_audio_input_permission() -> AudioInputPermissionStatus {
        AudioInputPermissionStatus::Authorized
    }

    pub fn create_virtual_sink(controls: Arc<AudioRuntimeControls>) -> Box<dyn AudioSink> {
        Box::new(wasapi::WasapiVirtualSink::new(controls))
    }

    pub fn create_virtual_source(controls: Arc<AudioRuntimeControls>) -> Box<dyn AudioSource> {
        Box::new(wasapi::WasapiVirtualSource::new(controls))
    }

    pub fn enumerate_virtual_devices() -> Vec<VirtualAudioDevice> {
        wasapi::enumerate_virtual_devices()
    }

    pub fn select_default_routing(devices: &[VirtualAudioDevice]) -> RoutingSelection {
        wasapi::select_default_routing(devices)
    }

    pub fn sanitize_routing_selection(
        devices: &[VirtualAudioDevice],
        desired_output_uid: Option<&str>,
        desired_input_uid: Option<&str>,
    ) -> RoutingSelection {
        wasapi::sanitize_routing_selection(devices, desired_output_uid, desired_input_uid)
    }

    pub fn check_driver_setup_status_from_devices(
        devices: &[VirtualAudioDevice],
    ) -> DriverSetupStatus {
        driver_setup::check_driver_setup_status_from_devices(devices)
    }

    pub fn check_driver_setup_status() -> DriverSetupStatus {
        driver_setup::check_driver_setup_status()
    }

    pub fn install_virtual_driver() -> Result<String> {
        driver_setup::install_virtual_driver()
    }

    pub fn virtual_driver_download_url() -> &'static str {
        driver_setup::VB_CABLE_DOWNLOAD_URL
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod imp {
    use super::*;
    use anyhow::bail;

    pub struct AudioThreadQosGuard;
    impl AudioThreadQosGuard {
        pub fn enter(_workgroup_ptr: Option<*mut c_void>) -> Self {
            Self
        }
    }

    pub struct LatencyActivityGuard;
    impl LatencyActivityGuard {
        pub fn acquire(_reason: &str) -> Self {
            Self
        }
    }

    #[derive(Default)]
    pub struct DeviceChangeWatcher;
    impl DeviceChangeWatcher {
        pub fn new() -> Self {
            Self
        }
        pub fn take_dirty(&self) -> bool {
            false
        }
    }

    pub fn create_virtual_sink(_controls: Arc<AudioRuntimeControls>) -> Box<dyn AudioSink> {
        unreachable!("Unsupported platform audio sink")
    }

    pub fn audio_input_permission_status() -> AudioInputPermissionStatus {
        AudioInputPermissionStatus::Authorized
    }

    pub fn request_audio_input_permission() -> AudioInputPermissionStatus {
        AudioInputPermissionStatus::Authorized
    }

    pub fn create_virtual_source(_controls: Arc<AudioRuntimeControls>) -> Box<dyn AudioSource> {
        unreachable!("Unsupported platform audio source")
    }

    pub fn enumerate_virtual_devices() -> Vec<VirtualAudioDevice> {
        Vec::new()
    }

    pub fn select_default_routing(_devices: &[VirtualAudioDevice]) -> RoutingSelection {
        RoutingSelection {
            output_sink_uid: None,
            input_capture_uid: None,
        }
    }

    pub fn sanitize_routing_selection(
        _devices: &[VirtualAudioDevice],
        _desired_output_uid: Option<&str>,
        _desired_input_uid: Option<&str>,
    ) -> RoutingSelection {
        RoutingSelection {
            output_sink_uid: None,
            input_capture_uid: None,
        }
    }

    pub fn check_driver_setup_status_from_devices(
        _devices: &[VirtualAudioDevice],
    ) -> DriverSetupStatus {
        DriverSetupStatus {
            platform: std::env::consts::OS.to_string(),
            has_virtual_driver: false,
            homebrew_available: false,
            auto_install_available: false,
            recommended_driver_name: "Virtual Audio Bus".to_string(),
            install_button_label: String::new(),
            download_button_label: "Download Driver".to_string(),
            detected_names: Vec::new(),
        }
    }

    pub fn check_driver_setup_status() -> DriverSetupStatus {
        check_driver_setup_status_from_devices(&[])
    }

    pub fn install_virtual_driver() -> Result<String> {
        bail!("Virtual audio driver auto-install is unsupported on this OS.")
    }

    pub fn virtual_driver_download_url() -> &'static str {
        "https://vb-audio.com/Cable/"
    }
}

pub use imp::{
    AudioThreadQosGuard, DeviceChangeWatcher, LatencyActivityGuard, audio_input_permission_status,
    check_driver_setup_status, check_driver_setup_status_from_devices, create_virtual_sink,
    create_virtual_source, enumerate_virtual_devices, install_virtual_driver,
    request_audio_input_permission, sanitize_routing_selection, select_default_routing,
    virtual_driver_download_url,
};

pub fn missing_virtual_sink_message() -> &'static str {
    if cfg!(target_os = "windows") {
        "No virtual audio output sink selected. Install VB-Cable first."
    } else if cfg!(target_os = "macos") {
        "No virtual audio output sink selected. Install BlackHole 2ch first."
    } else {
        "No virtual audio output sink selected."
    }
}

pub fn enter_audio_thread_qos(workgroup_addr: Option<usize>) -> AudioThreadQosGuard {
    AudioThreadQosGuard::enter(workgroup_addr.map(|addr| addr as *mut c_void))
}
