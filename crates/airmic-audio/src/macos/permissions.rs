use crate::AudioInputPermissionStatus;
use block2::RcBlock;
use objc2::msg_send;
use objc2::rc::autoreleasepool;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use parking_lot::Mutex;
use std::sync::{Arc, mpsc};
use std::time::Duration;

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeAudio: *const AnyObject;
}

/// Checks the current macOS TCC authorization status for audio input (`AVCaptureDevice`).
pub fn audio_input_permission_status() -> AudioInputPermissionStatus {
    autoreleasepool(|_| {
        let Some(cls) = AnyClass::get(c"AVCaptureDevice") else {
            return AudioInputPermissionStatus::Authorized;
        };
        let media_type = unsafe { AVMediaTypeAudio };
        if media_type.is_null() {
            return AudioInputPermissionStatus::NotDetermined;
        }
        let status: isize = unsafe { msg_send![cls, authorizationStatusForMediaType: media_type] };
        match status {
            0 => AudioInputPermissionStatus::NotDetermined,
            1 => AudioInputPermissionStatus::Restricted,
            2 => AudioInputPermissionStatus::Denied,
            3 => AudioInputPermissionStatus::Authorized,
            _ => AudioInputPermissionStatus::NotDetermined,
        }
    })
}

/// Prompts the user for macOS Microphone permission if status is `NotDetermined`.
/// Otherwise returns the existing authorization status immediately.
pub fn request_audio_input_permission() -> AudioInputPermissionStatus {
    let current = audio_input_permission_status();
    if current != AudioInputPermissionStatus::NotDetermined {
        return current;
    }

    let (tx, rx) = mpsc::sync_channel::<bool>(1);
    let tx_slot = Arc::new(Mutex::new(Some(tx)));

    let invoked = autoreleasepool(|_| {
        let Some(cls) = AnyClass::get(c"AVCaptureDevice") else {
            return false;
        };
        let media_type = unsafe { AVMediaTypeAudio };
        if media_type.is_null() {
            return false;
        }

        let block = RcBlock::new(move |granted: Bool| {
            if let Some(sender) = tx_slot.lock().take() {
                let _ = sender.send(granted.as_bool());
            }
        });
        unsafe {
            let _: () =
                msg_send![cls, requestAccessForMediaType: media_type, completionHandler: &*block];
        }
        true
    });

    if !invoked {
        return audio_input_permission_status();
    }

    match rx.recv_timeout(Duration::from_secs(60)) {
        Ok(granted) => {
            let refreshed = audio_input_permission_status();
            if refreshed != AudioInputPermissionStatus::NotDetermined {
                refreshed
            } else if granted {
                AudioInputPermissionStatus::Authorized
            } else {
                AudioInputPermissionStatus::Denied
            }
        }
        Err(_) => audio_input_permission_status(),
    }
}
