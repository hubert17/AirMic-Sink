use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_foundation::{NSActivityOptions, NSObjectProtocol, NSProcessInfo, NSString};
use std::ffi::c_void;
use std::mem::zeroed;

const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;

#[repr(C)]
struct OsWorkgroupJoinToken {
    sig: u32,
    opaque: [u8; 36],
}

unsafe extern "C" {
    fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
    fn os_workgroup_join(wg: *mut c_void, token_out: *mut OsWorkgroupJoinToken) -> i32;
    fn os_workgroup_leave(wg: *mut c_void, token: *mut OsWorkgroupJoinToken) -> i32;
    fn os_release(obj: *mut c_void);
}

/// Promotes the calling thread to `QOS_CLASS_USER_INTERACTIVE` and optionally joins
/// the CoreAudio device's `os_workgroup_t` for Apple Silicon P-core deadline scheduling.
pub struct AudioThreadQosGuard {
    wg: *mut c_void,
    token: OsWorkgroupJoinToken,
    joined: bool,
}

impl AudioThreadQosGuard {
    pub fn enter(workgroup_ptr: Option<*mut c_void>) -> Self {
        unsafe {
            let _ = pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0);
        }

        let mut token: OsWorkgroupJoinToken = unsafe { zeroed() };
        let mut joined = false;
        let wg = workgroup_ptr.unwrap_or(std::ptr::null_mut());

        if !wg.is_null() {
            let rc = unsafe { os_workgroup_join(wg, &mut token) };
            if rc == 0 {
                joined = true;
                tracing::debug!(
                    "Audio worker joined CoreAudio os_workgroup (Apple Silicon P-core scheduling)."
                );
            } else {
                tracing::debug!(
                    "os_workgroup_join returned {rc}; using QOS_CLASS_USER_INTERACTIVE fallback."
                );
                unsafe { os_release(wg) };
            }
        }

        Self {
            wg: if joined { wg } else { std::ptr::null_mut() },
            token,
            joined,
        }
    }
}

impl Drop for AudioThreadQosGuard {
    fn drop(&mut self) {
        if self.joined && !self.wg.is_null() {
            unsafe {
                let _ = os_workgroup_leave(self.wg, &mut self.token);
                os_release(self.wg);
            }
            self.joined = false;
            self.wg = std::ptr::null_mut();
        }
    }
}

/// Suppresses macOS App Nap while an active audio stream is running via `NSProcessInfo`.
pub struct LatencyActivityGuard {
    activity: Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
}

// NSProcessInfo endActivity is thread-safe for activity tokens.
unsafe impl Send for LatencyActivityGuard {}
unsafe impl Sync for LatencyActivityGuard {}

impl LatencyActivityGuard {
    pub fn acquire(reason: &str) -> Self {
        let activity = autoreleasepool(|_| {
            let info = NSProcessInfo::processInfo();
            let ns_reason = NSString::from_str(reason);
            let options = NSActivityOptions::UserInitiatedAllowingIdleSystemSleep
                | NSActivityOptions::LatencyCritical;
            info.beginActivityWithOptions_reason(options, &ns_reason)
        });
        Self {
            activity: Some(activity),
        }
    }
}

impl Drop for LatencyActivityGuard {
    fn drop(&mut self) {
        if let Some(token) = self.activity.take() {
            autoreleasepool(|_| {
                let info = NSProcessInfo::processInfo();
                unsafe {
                    info.endActivity(&token);
                }
            });
        }
    }
}
