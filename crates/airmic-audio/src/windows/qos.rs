use std::ffi::c_void;
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::{TIMERR_NOERROR, timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Power::{
    PowerClearRequest, PowerCreateRequest, PowerRequestExecutionRequired, PowerRequestSystemRequired,
    PowerSetRequest,
};
use windows::Win32::System::Threading::{
    AVRT_PRIORITY_CRITICAL, AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
    AvSetMmThreadPriority, CreateEventW, INFINITE, POWER_REQUEST_CONTEXT_SIMPLE_STRING,
    REASON_CONTEXT, REASON_CONTEXT_0, SetEvent, WaitForSingleObject,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

const POWER_REQUEST_CONTEXT_VERSION: u32 = 0;

/// Promotes the calling thread to Windows MMCSS `"Pro Audio"` (`AVRT_PRIORITY_CRITICAL`)
/// and requests 1 ms multimedia timer granularity so real-time audio workers wake reliably
/// at 10 ms / 20 ms tick boundaries on Windows 11 (`x64` & `ARM64`).
pub struct AudioThreadQosGuard {
    avrt_handle: Option<HANDLE>,
    timer_raised: bool,
}

impl AudioThreadQosGuard {
    pub fn enter(_workgroup_ptr: Option<*mut c_void>) -> Self {
        let mut task_index = 0u32;
        let avrt_handle = match unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_index) }
        {
            Ok(handle) => {
                let _ = unsafe { AvSetMmThreadPriority(handle, AVRT_PRIORITY_CRITICAL) };
                tracing::debug!("Audio thread registered with MMCSS 'Pro Audio' (task={task_index}).");
                Some(handle)
            }
            Err(err) => {
                tracing::debug!("AvSetMmThreadCharacteristicsW('Pro Audio') skipped: {err}");
                None
            }
        };

        let timer_raised = unsafe { timeBeginPeriod(1) } == TIMERR_NOERROR;
        Self {
            avrt_handle,
            timer_raised,
        }
    }
}

impl Drop for AudioThreadQosGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.avrt_handle.take() {
            let _ = unsafe { AvRevertMmThreadCharacteristics(handle) };
        }
        if self.timer_raised {
            let _ = unsafe { timeEndPeriod(1) };
            self.timer_raised = false;
        }
    }
}

/// Prevents Windows Modern Standby / EcoQoS throttling while an active WebRTC audio stream
/// is running, using a process-wide Win32 `PowerRequest` handle (`Send + Sync`).
pub struct LatencyActivityGuard {
    power_request: Option<HANDLE>,
    timer_raised: bool,
}

// Win32 power request handles are kernel objects safe to clear/close from any thread.
unsafe impl Send for LatencyActivityGuard {}
unsafe impl Sync for LatencyActivityGuard {}

impl LatencyActivityGuard {
    pub fn acquire(reason: &str) -> Self {
        let wide_reason = HSTRING::from(reason);
        let context = REASON_CONTEXT {
            Version: POWER_REQUEST_CONTEXT_VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: PWSTR(wide_reason.as_ptr().cast_mut()),
            },
        };

        let power_request = match unsafe { PowerCreateRequest(&context) } {
            Ok(handle) => {
                let _ = unsafe { PowerSetRequest(handle, PowerRequestSystemRequired) };
                let _ = unsafe { PowerSetRequest(handle, PowerRequestExecutionRequired) };
                Some(handle)
            }
            Err(err) => {
                tracing::debug!("PowerCreateRequest unavailable: {err}");
                None
            }
        };

        let timer_raised = unsafe { timeBeginPeriod(1) } == TIMERR_NOERROR;
        Self {
            power_request,
            timer_raised,
        }
    }
}

impl Drop for LatencyActivityGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.power_request.take() {
            unsafe {
                let _ = PowerClearRequest(handle, PowerRequestExecutionRequired);
                let _ = PowerClearRequest(handle, PowerRequestSystemRequired);
                let _ = CloseHandle(handle);
            }
        }
        if self.timer_raised {
            let _ = unsafe { timeEndPeriod(1) };
            self.timer_raised = false;
        }
    }
}

/// Lightweight auto-reset Win32 Event wrapper for lock-free thread wakeup and instant shutdown.
pub struct RtEvent {
    handle: HANDLE,
}

unsafe impl Send for RtEvent {}
unsafe impl Sync for RtEvent {}

impl RtEvent {
    pub fn new() -> windows::core::Result<Self> {
        let handle = unsafe { CreateEventW(None, false, false, PCWSTR::null())? };
        Ok(Self { handle })
    }

    #[inline]
    pub fn signal(&self) {
        let _ = unsafe { SetEvent(self.handle) };
    }

    pub fn wait(&self) -> bool {
        unsafe { WaitForSingleObject(self.handle, INFINITE) == WAIT_OBJECT_0 }
    }

    pub fn wait_timeout(&self, dur: Duration) -> bool {
        let ms = dur.as_millis().min((u32::MAX - 1) as u128) as u32;
        unsafe { WaitForSingleObject(self.handle, ms) == WAIT_OBJECT_0 }
    }

    #[inline]
    pub fn as_handle(&self) -> HANDLE {
        self.handle
    }
}

impl Drop for RtEvent {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.handle) };
    }
}
