use crate::{
    AudioRuntimeControls, AudioSink, AudioSource, RING_BUFFER_DURATION_MS, RoutingSelection,
    TARGET_SAMPLE_RATE, VirtualAudioDevice,
};
use anyhow::{Result, anyhow, bail};
use core_foundation::base::TCFType;
use core_foundation::string::{CFString, CFStringRef};
use coreaudio_sys::*;
use rtrb::{Consumer, Producer, RingBuffer};
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::slice;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const K_AUDIO_DEVICE_PROPERTY_IO_THREAD_OS_WORKGROUP: AudioObjectPropertySelector =
    u32::from_be_bytes(*b"oswg");
const DESIRED_IO_BUFFER_FRAMES: u32 = 128;

unsafe extern "C" {
    fn dispatch_semaphore_create(value: isize) -> *mut c_void;
    fn dispatch_semaphore_signal(dsema: *mut c_void) -> isize;
    fn dispatch_semaphore_wait(dsema: *mut c_void, timeout: u64) -> isize;
    fn dispatch_time(when: u64, delta: i64) -> u64;
    fn dispatch_release(object: *mut c_void);
}

struct RtSemaphore(*mut c_void);
unsafe impl Send for RtSemaphore {}
unsafe impl Sync for RtSemaphore {}

impl RtSemaphore {
    fn new() -> Self {
        let raw = unsafe { dispatch_semaphore_create(0) };
        Self(raw)
    }

    #[inline]
    fn signal(&self) {
        if !self.0.is_null() {
            unsafe {
                dispatch_semaphore_signal(self.0);
            }
        }
    }

    fn wait_timeout(&self, dur: Duration) {
        if !self.0.is_null() {
            let delta = dur.as_nanos().min(i64::MAX as u128) as i64;
            unsafe {
                let t = dispatch_time(0, delta);
                let _ = dispatch_semaphore_wait(self.0, t);
            }
        } else {
            std::thread::sleep(dur);
        }
    }
}

impl Drop for RtSemaphore {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                dispatch_release(self.0);
            }
            self.0 = null_mut();
        }
    }
}

/// Strictly classifies whether a CoreAudio device is an eligible user virtual audio bus
/// (e.g. BlackHole, VB-Cable, Loopback, Soundflower, Virtual Audio) and NEVER a physical speaker/mic
/// or an app-internal capture plugin (like Teams/Zoom/NDI internal screen-share drivers).
pub fn classify_virtual_device(
    name: &str,
    manufacturer: &str,
    transport_type: u32,
) -> Option<u8> {
    let lower_name = name.to_lowercase();
    let lower_mfg = manufacturer.to_lowercase();

    let physical_transports = [
        kAudioDeviceTransportTypeBuiltIn,
        kAudioDeviceTransportTypeUSB,
        kAudioDeviceTransportTypeBluetooth,
        kAudioDeviceTransportTypeBluetoothLE,
        kAudioDeviceTransportTypePCI,
        kAudioDeviceTransportTypeFireWire,
        kAudioDeviceTransportTypeHDMI,
        kAudioDeviceTransportTypeDisplayPort,
        kAudioDeviceTransportTypeAirPlay,
        kAudioDeviceTransportTypeAVB,
        kAudioDeviceTransportTypeThunderbolt,
    ];
    if physical_transports.contains(&transport_type) {
        return None;
    }

    let excluded_internal_drivers = [
        "microsoft teams audio",
        "zoomaudiodevice",
        "webexmediaaudiodevice",
        "ndi audio",
        "steam streaming",
        "parsec virtual",
        "discord",
    ];
    if excluded_internal_drivers
        .iter()
        .any(|pat| lower_name.contains(pat))
    {
        return None;
    }

    if lower_name.contains("blackhole 2ch") {
        return Some(100);
    }
    if lower_name.contains("blackhole 16ch") {
        return Some(95);
    }
    if lower_name.contains("blackhole") || lower_mfg.contains("existential audio") {
        return Some(90);
    }
    if lower_name.contains("vb-cable")
        || lower_name.contains("cable")
        || lower_mfg.contains("vb audio")
    {
        return Some(85);
    }
    if lower_name.contains("loopback")
        || lower_name.contains("soundflower")
        || lower_mfg.contains("rogue amoeba")
        || lower_name.contains("groundcontrol")
        || lower_name.contains("virtual audio")
    {
        return Some(80);
    }
    if lower_name.contains("virtual") || transport_type == kAudioDeviceTransportTypeVirtual {
        return Some(60);
    }

    None
}

pub fn enumerate_virtual_devices() -> Vec<VirtualAudioDevice> {
    let mut result = Vec::new();

    for id in query_all_audio_device_ids() {
        let Some(uid) = query_cfstring_property(
            id,
            kAudioDevicePropertyDeviceUID,
            kAudioObjectPropertyScopeGlobal,
        ) else {
            continue;
        };

        let name = query_cfstring_property(
            id,
            kAudioObjectPropertyName,
            kAudioObjectPropertyScopeGlobal,
        )
        .unwrap_or_else(|| uid.clone());

        let manufacturer = query_cfstring_property(
            id,
            kAudioObjectPropertyManufacturer,
            kAudioObjectPropertyScopeGlobal,
        )
        .unwrap_or_default();

        let transport_type = query_u32_property(
            id,
            kAudioDevicePropertyTransportType,
            kAudioObjectPropertyScopeGlobal,
        )
        .unwrap_or(kAudioDeviceTransportTypeUnknown);

        let Some(priority) = classify_virtual_device(&name, &manufacturer, transport_type) else {
            continue;
        };

        let input_channels = query_stream_channel_count(id, kAudioObjectPropertyScopeInput);
        let output_channels = query_stream_channel_count(id, kAudioObjectPropertyScopeOutput);
        if input_channels == 0 && output_channels == 0 {
            continue;
        }

        let sample_rate = query_f64_property(
            id,
            kAudioDevicePropertyNominalSampleRate,
            kAudioObjectPropertyScopeGlobal,
        )
        .map(|r| r.round() as u32)
        .unwrap_or(TARGET_SAMPLE_RATE);

        result.push(VirtualAudioDevice {
            id,
            uid,
            name,
            manufacturer,
            input_channels,
            output_channels,
            sample_rate,
            priority,
            is_default_output: false,
        });
    }

    result.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| a.name.cmp(&b.name))
    });
    result
}

pub fn is_same_virtual_bus(a: &VirtualAudioDevice, b: &VirtualAudioDevice) -> bool {
    if a.uid == b.uid || a.id == b.id {
        return true;
    }
    a.name.trim().eq_ignore_ascii_case(b.name.trim())
}

pub fn select_default_routing(devices: &[VirtualAudioDevice]) -> RoutingSelection {
    let outputs: Vec<&VirtualAudioDevice> = devices.iter().filter(|d| d.has_output()).collect();
    let inputs: Vec<&VirtualAudioDevice> = devices.iter().filter(|d| d.has_input()).collect();

    if outputs.is_empty() {
        return RoutingSelection {
            output_sink_uid: None,
            input_capture_uid: None,
        };
    }

    let bh_2ch = outputs
        .iter()
        .find(|d| d.name.to_lowercase().contains("blackhole 2ch"))
        .copied();
    let bh_16ch = inputs
        .iter()
        .find(|d| d.name.to_lowercase().contains("blackhole 16ch"))
        .copied();

    if let (Some(out_dev), Some(in_dev)) = (bh_2ch, bh_16ch)
        && !is_same_virtual_bus(out_dev, in_dev)
    {
        return RoutingSelection {
            output_sink_uid: Some(out_dev.uid.clone()),
            input_capture_uid: Some(in_dev.uid.clone()),
        };
    }

    let chosen_output = bh_2ch.unwrap_or(outputs[0]);
    let chosen_input = inputs
        .into_iter()
        .find(|cand| !is_same_virtual_bus(chosen_output, cand))
        .map(|d| d.uid.clone());

    RoutingSelection {
        output_sink_uid: Some(chosen_output.uid.clone()),
        input_capture_uid: chosen_input,
    }
}

pub fn sanitize_routing_selection(
    devices: &[VirtualAudioDevice],
    desired_output_uid: Option<&str>,
    desired_input_uid: Option<&str>,
) -> RoutingSelection {
    let defaults = select_default_routing(devices);

    let output_dev = desired_output_uid
        .and_then(|uid| devices.iter().find(|d| d.uid == uid && d.has_output()))
        .or_else(|| {
            defaults
                .output_sink_uid
                .as_deref()
                .and_then(|uid| devices.iter().find(|d| d.uid == uid))
        });

    let Some(out_dev) = output_dev else {
        return RoutingSelection {
            output_sink_uid: None,
            input_capture_uid: None,
        };
    };

    let input_uid = match desired_input_uid {
        None => None,
        Some(req_uid) => devices
            .iter()
            .find(|d| d.uid == req_uid && d.has_input() && !is_same_virtual_bus(out_dev, d))
            .map(|d| d.uid.clone()),
    };

    RoutingSelection {
        output_sink_uid: Some(out_dev.uid.clone()),
        input_capture_uid: input_uid,
    }
}

pub struct DeviceChangeWatcher {
    dirty: Arc<AtomicBool>,
    raw_flag_ptr: *const AtomicBool,
}

unsafe impl Send for DeviceChangeWatcher {}
unsafe impl Sync for DeviceChangeWatcher {}

unsafe extern "C" fn hardware_devices_listener(
    _in_object_id: AudioObjectID,
    _in_number_addresses: UInt32,
    _in_addresses: *const AudioObjectPropertyAddress,
    in_client_data: *mut c_void,
) -> OSStatus {
    if !in_client_data.is_null() {
        let flag = unsafe { &*(in_client_data as *const AtomicBool) };
        flag.store(true, Ordering::Release);
    }
    0
}

impl Default for DeviceChangeWatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl DeviceChangeWatcher {
    pub fn new() -> Self {
        let dirty = Arc::new(AtomicBool::new(false));
        let raw_flag_ptr = Arc::into_raw(dirty.clone());
        let addr = AudioObjectPropertyAddress {
            mSelector: kAudioHardwarePropertyDevices,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain,
        };
        unsafe {
            let _ = AudioObjectAddPropertyListener(
                kAudioObjectSystemObject,
                &addr,
                Some(hardware_devices_listener),
                raw_flag_ptr as *mut c_void,
            );
        }
        Self {
            dirty,
            raw_flag_ptr,
        }
    }

    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }
}

impl Drop for DeviceChangeWatcher {
    fn drop(&mut self) {
        let addr = AudioObjectPropertyAddress {
            mSelector: kAudioHardwarePropertyDevices,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain,
        };
        unsafe {
            let _ = AudioObjectRemovePropertyListener(
                kAudioObjectSystemObject,
                &addr,
                Some(hardware_devices_listener),
                self.raw_flag_ptr as *mut c_void,
            );
            let _ = Arc::from_raw(self.raw_flag_ptr);
        }
    }
}

struct SinkCallbackContext {
    consumer: Consumer<f32>,
    controls: Arc<AudioRuntimeControls>,
    sample_rate: f32,
    last_l: f32,
    last_r: f32,
    in_underrun: bool,
}

unsafe extern "C" fn sink_io_proc(
    _in_device: AudioObjectID,
    _in_now: *const AudioTimeStamp,
    _in_input_data: *const AudioBufferList,
    _in_input_time: *const AudioTimeStamp,
    out_output_data: *mut AudioBufferList,
    _in_output_time: *const AudioTimeStamp,
    in_client_data: *mut c_void,
) -> OSStatus {
    if out_output_data.is_null() || in_client_data.is_null() {
        return 0;
    }

    let ctx = unsafe { &mut *(in_client_data as *mut SinkCallbackContext) };
    let abl = unsafe { &mut *out_output_data };
    let num_buffers = abl.mNumberBuffers as usize;
    if num_buffers == 0 {
        return 0;
    }

    let buffers = unsafe { slice::from_raw_parts_mut(abl.mBuffers.as_mut_ptr(), num_buffers) };
    let ch0 = (buffers[0].mNumberChannels as usize).max(1);
    let frames = (buffers[0].mDataByteSize as usize) / (size_of::<f32>() * ch0);
    if frames == 0 {
        return 0;
    }

    let buffered_frames_before = ctx.consumer.slots() / 2;
    let fill_ms = (buffered_frames_before as f32 * 1000.0) / ctx.sample_rate.max(8_000.0);
    ctx.controls.store_buffer_fill_ms(fill_ms);

    let mut sum_sq = 0.0_f32;
    let mut had_underrun = false;

    if num_buffers == 1 {
        let out_ch = (buffers[0].mNumberChannels as usize).max(1);
        let total_floats = (buffers[0].mDataByteSize as usize) / size_of::<f32>();
        if buffers[0].mData.is_null() || total_floats == 0 {
            return 0;
        }
        let dst = unsafe { slice::from_raw_parts_mut(buffers[0].mData as *mut f32, total_floats) };
        dst.fill(0.0);

        let safe_frames = frames.min(total_floats / out_ch);
        for f in 0..safe_frames {
            let (l, r) = match (ctx.consumer.pop(), ctx.consumer.pop()) {
                (Ok(lv), Ok(rv)) => {
                    ctx.in_underrun = false;
                    ctx.last_l = lv;
                    ctx.last_r = rv;
                    (lv, rv)
                }
                _ => {
                    if !ctx.in_underrun {
                        ctx.in_underrun = true;
                        had_underrun = true;
                    }
                    // Exponential micro-decay to zero over ~3ms avoids click/pop on underrun
                    ctx.last_l *= 0.94;
                    ctx.last_r *= 0.94;
                    (ctx.last_l, ctx.last_r)
                }
            };

            let base = f * out_ch;
            if out_ch == 1 {
                let m = (l + r) * 0.5;
                dst[base] = m;
                sum_sq += m * m;
            } else {
                dst[base] = l;
                dst[base + 1] = r;
                sum_sq += 0.5 * (l * l + r * r);
            }
        }
    } else {
        for buf in buffers.iter_mut() {
            if !buf.mData.is_null() && buf.mDataByteSize > 0 {
                let len = (buf.mDataByteSize as usize) / size_of::<f32>();
                let slice_out = unsafe { slice::from_raw_parts_mut(buf.mData as *mut f32, len) };
                slice_out.fill(0.0);
            }
        }

        let has_right = num_buffers >= 2 && !buffers[1].mData.is_null();
        let len0 = (buffers[0].mDataByteSize as usize) / size_of::<f32>();
        let safe_frames = frames.min(len0);

        for f in 0..safe_frames {
            let (l, r) = match (ctx.consumer.pop(), ctx.consumer.pop()) {
                (Ok(lv), Ok(rv)) => {
                    ctx.in_underrun = false;
                    ctx.last_l = lv;
                    ctx.last_r = rv;
                    (lv, rv)
                }
                _ => {
                    if !ctx.in_underrun {
                        ctx.in_underrun = true;
                        had_underrun = true;
                    }
                    ctx.last_l *= 0.94;
                    ctx.last_r *= 0.94;
                    (ctx.last_l, ctx.last_r)
                }
            };

            if !buffers[0].mData.is_null() {
                unsafe {
                    *(buffers[0].mData as *mut f32).add(f) = l;
                }
            }
            if has_right {
                let len1 = (buffers[1].mDataByteSize as usize) / size_of::<f32>();
                if f < len1 {
                    unsafe {
                        *(buffers[1].mData as *mut f32).add(f) = r;
                    }
                }
            }
            sum_sq += 0.5 * (l * l + r * r);
        }
    }

    if had_underrun {
        ctx.controls.inc_underruns();
    }
    let rms = (sum_sq / (frames as f32)).sqrt();
    ctx.controls.store_incoming_vu(rms);

    0
}

pub struct CoreAudioVirtualSink {
    controls: Arc<AudioRuntimeControls>,
    device_id: Option<AudioObjectID>,
    device_name: String,
    device_sample_rate: u32,
    proc_id: AudioDeviceIOProcID,
    callback_ctx_ptr: *mut SinkCallbackContext,
    producer: Option<Producer<f32>>,
    ring_capacity_samples: usize,
    is_running: bool,
}

unsafe impl Send for CoreAudioVirtualSink {}

impl CoreAudioVirtualSink {
    pub fn new(controls: Arc<AudioRuntimeControls>) -> Self {
        Self {
            controls,
            device_id: None,
            device_name: String::new(),
            device_sample_rate: TARGET_SAMPLE_RATE,
            proc_id: None,
            callback_ctx_ptr: null_mut(),
            producer: None,
            ring_capacity_samples: 0,
            is_running: false,
        }
    }

    fn cleanup_hal(&mut self) {
        self.stop();
        if let (Some(dev_id), Some(_)) = (self.device_id, self.proc_id) {
            unsafe {
                let _ = AudioDeviceDestroyIOProcID(dev_id, self.proc_id);
            }
        }
        self.proc_id = None;
        if !self.callback_ctx_ptr.is_null() {
            unsafe {
                let _ = Box::from_raw(self.callback_ctx_ptr);
            }
            self.callback_ctx_ptr = null_mut();
        }
        self.producer = None;
        self.ring_capacity_samples = 0;
        self.device_id = None;
    }
}

impl AudioSink for CoreAudioVirtualSink {
    fn initialize(&mut self, sample_rate: u32, target_device_uid: Option<&str>) -> Result<()> {
        self.cleanup_hal();

        let virtual_devices = enumerate_virtual_devices();
        let outputs: Vec<&VirtualAudioDevice> =
            virtual_devices.iter().filter(|d| d.has_output()).collect();

        if outputs.is_empty() {
            bail!("No virtual audio output sink found. Install BlackHole 2ch and try again.");
        }

        let target = if let Some(uid) = target_device_uid {
            outputs
                .iter()
                .find(|d| d.uid == uid)
                .copied()
                .ok_or_else(|| {
                    anyhow!("Selected virtual output device '{uid}' is no longer available.")
                })?
        } else {
            outputs[0]
        };

        let _ = try_set_nominal_sample_rate(target.id, sample_rate as f64);
        let _ = try_set_buffer_frame_size(target.id, DESIRED_IO_BUFFER_FRAMES);

        let actual_rate = query_f64_property(
            target.id,
            kAudioDevicePropertyNominalSampleRate,
            kAudioObjectPropertyScopeGlobal,
        )
        .map(|r| r.round() as u32)
        .unwrap_or(target.sample_rate)
        .max(8_000);

        self.controls.set_device_sample_rate(actual_rate);

        let ring_frames = ((actual_rate as usize) * RING_BUFFER_DURATION_MS) / 1000;
        let (producer, consumer) = RingBuffer::<f32>::new(ring_frames * 2);

        let ctx = Box::new(SinkCallbackContext {
            consumer,
            controls: self.controls.clone(),
            sample_rate: actual_rate as f32,
            last_l: 0.0,
            last_r: 0.0,
            in_underrun: false,
        });
        let ctx_ptr = Box::into_raw(ctx);

        let mut proc_id: AudioDeviceIOProcID = None;
        let status = unsafe {
            AudioDeviceCreateIOProcID(
                target.id,
                Some(sink_io_proc),
                ctx_ptr as *mut c_void,
                &mut proc_id,
            )
        };

        if status != 0 || proc_id.is_none() {
            unsafe {
                let _ = Box::from_raw(ctx_ptr);
            }
            bail!(
                "CoreAudio AudioDeviceCreateIOProcID failed for '{}' (OSStatus = {status})",
                target.name
            );
        }

        configure_ioproc_stream_usage(target.id, proc_id, false, true);

        self.device_id = Some(target.id);
        self.device_name = target.name.clone();
        self.device_sample_rate = actual_rate;
        self.proc_id = proc_id;
        self.callback_ctx_ptr = ctx_ptr;
        self.producer = Some(producer);
        self.ring_capacity_samples = ring_frames * 2;

        tracing::debug!(
            "Initialized CoreAudio Virtual Sink '{}' (id={}, rate={} Hz)",
            self.device_name,
            target.id,
            actual_rate
        );
        Ok(())
    }

    fn start(&mut self) -> Result<()> {
        if self.is_running {
            return Ok(());
        }
        let dev_id = self
            .device_id
            .ok_or_else(|| anyhow!("CoreAudioVirtualSink is not initialized"))?;
        let status = unsafe { AudioDeviceStart(dev_id, self.proc_id) };
        if status != 0 {
            bail!(
                "CoreAudio AudioDeviceStart failed for '{}' (OSStatus = {status})",
                self.device_name
            );
        }
        self.is_running = true;
        Ok(())
    }

    fn stop(&mut self) {
        if self.is_running {
            if let Some(dev_id) = self.device_id {
                unsafe {
                    let _ = AudioDeviceStop(dev_id, self.proc_id);
                }
            }
            self.is_running = false;
            self.controls.clear_incoming_vu();
            self.controls.store_buffer_fill_ms(0.0);
        }
    }

    fn write_stereo_f32(&mut self, stereo_f32: &[f32]) -> usize {
        let Some(producer) = self.producer.as_mut() else {
            return 0;
        };
        if stereo_f32.is_empty() {
            return 0;
        }
        let free_slots = producer.slots();
        let writable = (free_slots.min(stereo_f32.len()) / 2) * 2;
        if writable == 0 {
            return 0;
        }
        if let Ok(chunk) = producer.write_chunk_uninit(writable) {
            chunk.fill_from_iter(stereo_f32[..writable].iter().copied());
            return writable / 2;
        }
        0
    }

    fn buffered_frames(&self) -> usize {
        self.producer
            .as_ref()
            .map(|p| self.ring_capacity_samples.saturating_sub(p.slots()) / 2)
            .unwrap_or(0)
    }

    fn device_name(&self) -> &str {
        &self.device_name
    }

    fn device_sample_rate(&self) -> u32 {
        self.device_sample_rate
    }

    fn os_workgroup_addr(&self) -> Option<usize> {
        let dev_id = self.device_id?;
        let addr = AudioObjectPropertyAddress {
            mSelector: K_AUDIO_DEVICE_PROPERTY_IO_THREAD_OS_WORKGROUP,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain,
        };
        let mut wg: *mut c_void = null_mut();
        let mut size = size_of::<*mut c_void>() as UInt32;
        let status = unsafe {
            AudioObjectGetPropertyData(
                dev_id,
                &addr,
                0,
                null(),
                &mut size,
                (&mut wg as *mut *mut c_void) as *mut c_void,
            )
        };
        if status == 0 && !wg.is_null() {
            Some(wg as usize)
        } else {
            None
        }
    }
}

impl Drop for CoreAudioVirtualSink {
    fn drop(&mut self) {
        self.cleanup_hal();
    }
}

struct SourceCallbackContext {
    producer: Producer<f32>,
    controls: Arc<AudioRuntimeControls>,
    notify_sem: Arc<RtSemaphore>,
}

unsafe extern "C" fn source_io_proc(
    _in_device: AudioObjectID,
    _in_now: *const AudioTimeStamp,
    in_input_data: *const AudioBufferList,
    _in_input_time: *const AudioTimeStamp,
    _out_output_data: *mut AudioBufferList,
    _in_output_time: *const AudioTimeStamp,
    in_client_data: *mut c_void,
) -> OSStatus {
    if in_input_data.is_null() || in_client_data.is_null() {
        return 0;
    }

    let ctx = unsafe { &mut *(in_client_data as *mut SourceCallbackContext) };
    let abl = unsafe { &*in_input_data };
    let num_buffers = abl.mNumberBuffers as usize;
    if num_buffers == 0 {
        return 0;
    }

    let buffers = unsafe { slice::from_raw_parts(abl.mBuffers.as_ptr(), num_buffers) };
    if buffers[0].mData.is_null() || buffers[0].mDataByteSize == 0 {
        return 0;
    }

    let mut sum_sq = 0.0_f32;
    let mut captured_frames = 0_usize;

    if num_buffers == 1 {
        let in_ch = (buffers[0].mNumberChannels as usize).max(1);
        let total_floats = (buffers[0].mDataByteSize as usize) / size_of::<f32>();
        let frames = total_floats / in_ch;
        if frames == 0 {
            return 0;
        }
        let src = unsafe { slice::from_raw_parts(buffers[0].mData as *const f32, total_floats) };
        let writable_frames = frames.min(ctx.producer.slots() / 2);

        if writable_frames > 0
            && let Ok(mut chunk) = ctx.producer.write_chunk_uninit(writable_frames * 2)
        {
            let (s1, s2) = chunk.as_mut_slices();
            let mut written = 0_usize;
            for f in 0..writable_frames {
                let base = f * in_ch;
                let l = src[base];
                let r = if in_ch >= 2 { src[base + 1] } else { l };
                sum_sq += 0.5 * (l * l + r * r);
                for val in [l, r] {
                    if written < s1.len() {
                        s1[written].write(val);
                    } else {
                        s2[written - s1.len()].write(val);
                    }
                    written += 1;
                }
            }
            unsafe { chunk.commit(written) };
            captured_frames = writable_frames;
        }
    } else {
        let frames = (buffers[0].mDataByteSize as usize) / size_of::<f32>();
        let has_right = num_buffers >= 2 && !buffers[1].mData.is_null();
        let frames_r = if has_right {
            (buffers[1].mDataByteSize as usize) / size_of::<f32>()
        } else {
            frames
        };
        let safe_frames = frames.min(frames_r);
        let writable_frames = safe_frames.min(ctx.producer.slots() / 2);

        if writable_frames > 0
            && let Ok(mut chunk) = ctx.producer.write_chunk_uninit(writable_frames * 2)
        {
            let src_l = unsafe { slice::from_raw_parts(buffers[0].mData as *const f32, safe_frames) };
            let src_r = if has_right {
                unsafe { slice::from_raw_parts(buffers[1].mData as *const f32, safe_frames) }
            } else {
                src_l
            };

            let (s1, s2) = chunk.as_mut_slices();
            let mut written = 0_usize;
            for f in 0..writable_frames {
                let l = src_l[f];
                let r = src_r[f];
                sum_sq += 0.5 * (l * l + r * r);
                for val in [l, r] {
                    if written < s1.len() {
                        s1[written].write(val);
                    } else {
                        s2[written - s1.len()].write(val);
                    }
                    written += 1;
                }
            }
            unsafe { chunk.commit(written) };
            captured_frames = writable_frames;
        }
    }

    if captured_frames > 0 {
        let rms = (sum_sq / (captured_frames as f32)).sqrt();
        ctx.controls.store_outgoing_vu(rms);
        ctx.notify_sem.signal();
    }

    0
}

pub struct CoreAudioVirtualSource {
    controls: Arc<AudioRuntimeControls>,
    device_id: Option<AudioObjectID>,
    device_name: String,
    device_sample_rate: u32,
    proc_id: AudioDeviceIOProcID,
    callback_ctx_ptr: *mut SourceCallbackContext,
    consumer: Option<Consumer<f32>>,
    notify_sem: Arc<RtSemaphore>,
    is_running: bool,
}

unsafe impl Send for CoreAudioVirtualSource {}

impl CoreAudioVirtualSource {
    pub fn new(controls: Arc<AudioRuntimeControls>) -> Self {
        Self {
            controls,
            device_id: None,
            device_name: String::new(),
            device_sample_rate: TARGET_SAMPLE_RATE,
            proc_id: None,
            callback_ctx_ptr: null_mut(),
            consumer: None,
            notify_sem: Arc::new(RtSemaphore::new()),
            is_running: false,
        }
    }

    fn cleanup_hal(&mut self) {
        self.stop();
        if let (Some(dev_id), Some(_)) = (self.device_id, self.proc_id) {
            unsafe {
                let _ = AudioDeviceDestroyIOProcID(dev_id, self.proc_id);
            }
        }
        self.proc_id = None;
        if !self.callback_ctx_ptr.is_null() {
            unsafe {
                let _ = Box::from_raw(self.callback_ctx_ptr);
            }
            self.callback_ctx_ptr = null_mut();
        }
        self.consumer = None;
        self.device_id = None;
    }
}

impl AudioSource for CoreAudioVirtualSource {
    fn initialize(&mut self, target_device_uid: &str) -> Result<()> {
        self.cleanup_hal();

        let perm = crate::macos::permissions::audio_input_permission_status();
        let perm = match perm {
            crate::AudioInputPermissionStatus::NotDetermined => {
                tracing::info!(
                    "macOS Microphone permission is NotDetermined; requesting access for virtual audio capture."
                );
                crate::macos::permissions::request_audio_input_permission()
            }
            other => other,
        };
        if matches!(
            perm,
            crate::AudioInputPermissionStatus::Denied
                | crate::AudioInputPermissionStatus::Restricted
        ) {
            tracing::warn!(
                "macOS Microphone permission is {perm:?}. CoreAudio input (including VB-Cable/BlackHole) will deliver silence until enabled in System Settings → Privacy & Security → Microphone."
            );
        }

        let virtual_devices = enumerate_virtual_devices();
        let target = virtual_devices
            .iter()
            .find(|d| d.uid == target_device_uid && d.has_input())
            .ok_or_else(|| {
                anyhow!("Selected virtual capture device '{target_device_uid}' is not available.")
            })?;

        let _ = try_set_nominal_sample_rate(target.id, TARGET_SAMPLE_RATE as f64);
        let _ = try_set_buffer_frame_size(target.id, DESIRED_IO_BUFFER_FRAMES);

        let actual_rate = query_f64_property(
            target.id,
            kAudioDevicePropertyNominalSampleRate,
            kAudioObjectPropertyScopeGlobal,
        )
        .map(|r| r.round() as u32)
        .unwrap_or(target.sample_rate)
        .max(8_000);

        let ring_frames = ((actual_rate as usize) * RING_BUFFER_DURATION_MS) / 1000;
        let (producer, consumer) = RingBuffer::<f32>::new(ring_frames * 2);

        let sem = Arc::new(RtSemaphore::new());
        let ctx = Box::new(SourceCallbackContext {
            producer,
            controls: self.controls.clone(),
            notify_sem: sem.clone(),
        });
        let ctx_ptr = Box::into_raw(ctx);

        let mut proc_id: AudioDeviceIOProcID = None;
        let status = unsafe {
            AudioDeviceCreateIOProcID(
                target.id,
                Some(source_io_proc),
                ctx_ptr as *mut c_void,
                &mut proc_id,
            )
        };

        if status != 0 || proc_id.is_none() {
            unsafe {
                let _ = Box::from_raw(ctx_ptr);
            }
            bail!(
                "CoreAudio source AudioDeviceCreateIOProcID failed for '{}' (OSStatus = {status})",
                target.name
            );
        }

        configure_ioproc_stream_usage(target.id, proc_id, true, false);

        self.device_id = Some(target.id);
        self.device_name = target.name.clone();
        self.device_sample_rate = actual_rate;
        self.proc_id = proc_id;
        self.callback_ctx_ptr = ctx_ptr;
        self.consumer = Some(consumer);
        self.notify_sem = sem;

        tracing::debug!(
            "Initialized CoreAudio Virtual Source '{}' (id={}, rate={} Hz)",
            self.device_name,
            target.id,
            actual_rate
        );
        Ok(())
    }

    fn start(&mut self) -> Result<()> {
        if self.is_running {
            return Ok(());
        }
        let dev_id = self
            .device_id
            .ok_or_else(|| anyhow!("CoreAudioVirtualSource is not initialized"))?;
        let status = unsafe { AudioDeviceStart(dev_id, self.proc_id) };
        if status != 0 {
            bail!(
                "CoreAudio source AudioDeviceStart failed for '{}' (OSStatus = {status})",
                self.device_name
            );
        }
        self.is_running = true;
        Ok(())
    }

    fn stop(&mut self) {
        if self.is_running {
            if let Some(dev_id) = self.device_id {
                unsafe {
                    let _ = AudioDeviceStop(dev_id, self.proc_id);
                }
            }
            self.is_running = false;
            self.controls.clear_outgoing_vu();
        }
    }

    fn read_stereo_f32(&mut self, out: &mut [f32]) -> usize {
        let Some(consumer) = self.consumer.as_mut() else {
            return 0;
        };
        let available = consumer.slots();
        let readable = (available.min(out.len()) / 2) * 2;
        if readable == 0 {
            return 0;
        }
        if let Ok(chunk) = consumer.read_chunk(readable) {
            let (s1, s2) = chunk.as_slices();
            let first = s1.len();
            out[..first].copy_from_slice(s1);
            if !s2.is_empty() {
                out[first..readable].copy_from_slice(s2);
            }
            chunk.commit_all();
            return readable;
        }
        0
    }

    fn wait_for_data(&self, timeout: Duration) {
        self.notify_sem.wait_timeout(timeout);
    }

    fn device_sample_rate(&self) -> u32 {
        self.device_sample_rate
    }

    fn device_name(&self) -> &str {
        &self.device_name
    }
}

impl Drop for CoreAudioVirtualSource {
    fn drop(&mut self) {
        self.cleanup_hal();
    }
}

fn query_all_audio_device_ids() -> Vec<AudioObjectID> {
    let addr = AudioObjectPropertyAddress {
        mSelector: kAudioHardwarePropertyDevices,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut byte_size: UInt32 = 0;
    let status =
        unsafe { AudioObjectGetPropertyDataSize(kAudioObjectSystemObject, &addr, 0, null(), &mut byte_size) };
    if status != 0 || byte_size == 0 {
        return Vec::new();
    }
    let count = (byte_size as usize) / size_of::<AudioObjectID>();
    let mut ids = vec![0_u32; count];
    let status = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject,
            &addr,
            0,
            null(),
            &mut byte_size,
            ids.as_mut_ptr() as *mut c_void,
        )
    };
    if status != 0 {
        return Vec::new();
    }
    ids.truncate((byte_size as usize) / size_of::<AudioObjectID>());
    ids
}

fn query_cfstring_property(
    obj_id: AudioObjectID,
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> Option<String> {
    let addr = AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut cf_ref: CFStringRef = null();
    let mut size = size_of::<CFStringRef>() as UInt32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            obj_id,
            &addr,
            0,
            null(),
            &mut size,
            (&mut cf_ref as *mut CFStringRef) as *mut c_void,
        )
    };
    if status != 0 || cf_ref.is_null() {
        return None;
    }
    let s = unsafe { CFString::wrap_under_create_rule(cf_ref) };
    Some(s.to_string())
}

fn query_u32_property(
    obj_id: AudioObjectID,
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> Option<u32> {
    let addr = AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut val: u32 = 0;
    let mut size = size_of::<u32>() as UInt32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            obj_id,
            &addr,
            0,
            null(),
            &mut size,
            (&mut val as *mut u32) as *mut c_void,
        )
    };
    if status == 0 { Some(val) } else { None }
}

fn query_f64_property(
    obj_id: AudioObjectID,
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> Option<f64> {
    let addr = AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut val: f64 = 0.0;
    let mut size = size_of::<f64>() as UInt32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            obj_id,
            &addr,
            0,
            null(),
            &mut size,
            (&mut val as *mut f64) as *mut c_void,
        )
    };
    if status == 0 { Some(val) } else { None }
}

fn query_stream_channel_count(obj_id: AudioObjectID, scope: AudioObjectPropertyScope) -> u32 {
    let addr = AudioObjectPropertyAddress {
        mSelector: kAudioDevicePropertyStreamConfiguration,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut size: UInt32 = 0;
    let status = unsafe { AudioObjectGetPropertyDataSize(obj_id, &addr, 0, null(), &mut size) };
    if status != 0 || size < size_of::<AudioBufferList>() as UInt32 {
        return 0;
    }
    let words = (size as usize).div_ceil(size_of::<u64>());
    let mut raw = vec![0_u64; words];
    let status = unsafe {
        AudioObjectGetPropertyData(
            obj_id,
            &addr,
            0,
            null(),
            &mut size,
            raw.as_mut_ptr() as *mut c_void,
        )
    };
    if status != 0 || (size as usize) < size_of::<AudioBufferList>() {
        return 0;
    }
    let abl = unsafe { &*(raw.as_ptr() as *const AudioBufferList) };
    let buf_offset = std::mem::offset_of!(AudioBufferList, mBuffers);
    let max_buffers = (size as usize).saturating_sub(buf_offset) / size_of::<AudioBuffer>();
    let n = (abl.mNumberBuffers as usize).min(max_buffers);
    let buffers = unsafe { slice::from_raw_parts(abl.mBuffers.as_ptr(), n) };
    buffers.iter().map(|b| b.mNumberChannels).sum()
}

fn try_set_nominal_sample_rate(obj_id: AudioObjectID, target_rate: f64) -> bool {
    let addr = AudioObjectPropertyAddress {
        mSelector: kAudioDevicePropertyNominalSampleRate,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut val = target_rate;
    let status = unsafe {
        AudioObjectSetPropertyData(
            obj_id,
            &addr,
            0,
            null(),
            size_of::<f64>() as UInt32,
            (&mut val as *mut f64) as *const c_void,
        )
    };
    status == 0
}

fn try_set_buffer_frame_size(obj_id: AudioObjectID, desired_frames: u32) -> bool {
    let range_addr = AudioObjectPropertyAddress {
        mSelector: kAudioDevicePropertyBufferFrameSizeRange,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut range: AudioValueRange = unsafe { zeroed() };
    let mut range_size = size_of::<AudioValueRange>() as UInt32;
    let clamped = if unsafe {
        AudioObjectGetPropertyData(
            obj_id,
            &range_addr,
            0,
            null(),
            &mut range_size,
            (&mut range as *mut AudioValueRange) as *mut c_void,
        )
    } == 0
    {
        let min_f = range.mMinimum.max(32.0) as u32;
        let max_f = range.mMaximum.max(min_f as f64) as u32;
        desired_frames.clamp(min_f, max_f)
    } else {
        desired_frames
    };

    let addr = AudioObjectPropertyAddress {
        mSelector: kAudioDevicePropertyBufferFrameSize,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut val = clamped;
    unsafe {
        AudioObjectSetPropertyData(
            obj_id,
            &addr,
            0,
            null(),
            size_of::<u32>() as UInt32,
            (&mut val as *mut u32) as *const c_void,
        ) == 0
    }
}

fn configure_ioproc_stream_usage(
    obj_id: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    enable_input: bool,
    enable_output: bool,
) {
    let Some(proc_ptr) = proc_id else {
        return;
    };

    for (scope, enabled) in [
        (kAudioObjectPropertyScopeInput, enable_input),
        (kAudioObjectPropertyScopeOutput, enable_output),
    ] {
        let addr = AudioObjectPropertyAddress {
            mSelector: kAudioDevicePropertyIOProcStreamUsage,
            mScope: scope,
            mElement: kAudioObjectPropertyElementMain,
        };
        let mut size: UInt32 = 0;
        if unsafe { AudioObjectGetPropertyDataSize(obj_id, &addr, 0, null(), &mut size) } != 0
            || size < size_of::<AudioHardwareIOProcStreamUsage>() as UInt32
        {
            continue;
        }
        let words = (size as usize).div_ceil(size_of::<u64>());
        let mut raw = vec![0_u64; words];
        let usage = unsafe { &mut *(raw.as_mut_ptr() as *mut AudioHardwareIOProcStreamUsage) };
        usage.mIOProc = proc_ptr as *mut c_void;
        if unsafe {
            AudioObjectGetPropertyData(
                obj_id,
                &addr,
                0,
                null(),
                &mut size,
                raw.as_mut_ptr() as *mut c_void,
            )
        } != 0
            || (size as usize) < size_of::<AudioHardwareIOProcStreamUsage>()
        {
            continue;
        }
        let usage = unsafe { &mut *(raw.as_mut_ptr() as *mut AudioHardwareIOProcStreamUsage) };
        let stream_offset = std::mem::offset_of!(AudioHardwareIOProcStreamUsage, mStreamIsOn);
        let max_streams = (size as usize).saturating_sub(stream_offset) / size_of::<UInt32>();
        let count = (usage.mNumberStreams as usize).min(max_streams);
        let streams = unsafe { slice::from_raw_parts_mut(usage.mStreamIsOn.as_mut_ptr(), count) };
        streams.fill(u32::from(enabled));
        let _ = unsafe {
            AudioObjectSetPropertyData(
                obj_id,
                &addr,
                0,
                null(),
                size,
                raw.as_ptr() as *const c_void,
            )
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excludes_physical_and_internal_meeting_drivers() {
        assert_eq!(
            classify_virtual_device("MacBook Pro Speakers", "Apple", kAudioDeviceTransportTypeBuiltIn),
            None
        );
        assert_eq!(
            classify_virtual_device("AirPods Pro", "Apple", kAudioDeviceTransportTypeBluetooth),
            None
        );
        assert_eq!(
            classify_virtual_device("Microsoft Teams Audio", "Microsoft", kAudioDeviceTransportTypeVirtual),
            None
        );
        assert_eq!(
            classify_virtual_device("BlackHole 2ch", "Existential Audio Inc.", kAudioDeviceTransportTypeVirtual),
            Some(100)
        );
        assert_eq!(
            classify_virtual_device("VB-Cable", "VB-Audio", kAudioDeviceTransportTypeVirtual),
            Some(85)
        );
    }

    #[test]
    fn never_selects_same_bus_for_sink_and_capture() {
        let bh2 = VirtualAudioDevice {
            id: 10,
            uid: "BlackHole2ch_UID".to_string(),
            name: "BlackHole 2ch".to_string(),
            manufacturer: "Existential Audio Inc.".to_string(),
            input_channels: 2,
            output_channels: 2,
            sample_rate: 48_000,
            priority: 100,
            is_default_output: false,
        };
        let single = select_default_routing(std::slice::from_ref(&bh2));
        assert_eq!(single.output_sink_uid.as_deref(), Some("BlackHole2ch_UID"));
        assert_eq!(single.input_capture_uid, None);

        let sanitized = sanitize_routing_selection(
            &[bh2],
            Some("BlackHole2ch_UID"),
            Some("BlackHole2ch_UID"),
        );
        assert_eq!(sanitized.input_capture_uid, None);
    }

    #[test]
    #[ignore]
    fn live_vbcable_coreaudio_loopback_roundtrip() {
        let perm = crate::macos::permissions::audio_input_permission_status();
        println!("macOS audio input permission status: {perm:?}");

        let devices = enumerate_virtual_devices();
        let vb = devices
            .iter()
            .find(|d| d.name.to_lowercase().contains("vb-cable"))
            .expect("VB-Cable virtual audio device not found on this Mac");
        println!("Using device: {} (uid={}, rate={} Hz)", vb.name, vb.uid, vb.sample_rate);

        let controls = Arc::new(AudioRuntimeControls::new());
        let mut sink = CoreAudioVirtualSink::new(controls.clone());
        let mut source = CoreAudioVirtualSource::new(controls.clone());

        sink.initialize(TARGET_SAMPLE_RATE, Some(&vb.uid))
            .expect("init VB-Cable sink");
        source.initialize(&vb.uid).expect("init VB-Cable source");

        source.start().expect("start VB-Cable source");
        sink.start().expect("start VB-Cable sink");

        let mut phase = 0.0_f32;
        let mut write_buf = vec![0.0_f32; 480 * 2];
        let mut read_buf = vec![0.0_f32; 4096];
        let mut peak_rms = 0.0_f32;
        let mut total_read_samples = 0_usize;

        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_millis(600) {
            for f in 0..480 {
                let s = 0.4 * phase.sin();
                phase += std::f32::consts::TAU * 440.0 / TARGET_SAMPLE_RATE as f32;
                if phase > std::f32::consts::TAU {
                    phase -= std::f32::consts::TAU;
                }
                write_buf[f * 2] = s;
                write_buf[f * 2 + 1] = s;
            }
            let _ = sink.write_stereo_f32(&write_buf);

            let n = source.read_stereo_f32(&mut read_buf);
            if n > 0 {
                total_read_samples += n;
                let rms = crate::compute_rms_f32(&read_buf[..n]);
                if rms > peak_rms {
                    peak_rms = rms;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        let outgoing_vu = controls.outgoing_vu();
        sink.stop();
        source.stop();

        println!(
            "VB-Cable loopback complete: total_read_samples={total_read_samples}, peak_rms={peak_rms:.5}, outgoing_vu={outgoing_vu:.5}"
        );
        if perm == crate::AudioInputPermissionStatus::Authorized {
            assert!(
                peak_rms > 0.05,
                "Permission is Authorized but VB-Cable captured near-silence (peak_rms={peak_rms:.5})"
            );
        }
    }
}
