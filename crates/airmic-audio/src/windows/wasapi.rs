use crate::windows::qos::{AudioThreadQosGuard, RtEvent};
use crate::{
    AudioRuntimeControls, AudioSink, AudioSource, RING_BUFFER_DURATION_MS, RoutingSelection,
    TARGET_SAMPLE_RATE, VirtualAudioDevice,
};
use anyhow::{Result, anyhow, bail};
use rtrb::{Consumer, Producer, RingBuffer};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use wasapi::{
    AudioCaptureClient, AudioClient, AudioClientProperties, AudioRenderClient, Device,
    DeviceEnumerator, DeviceEventCallbacks, Direction, Handle, SampleType, StreamCategory,
    StreamMode, StreamOption, TimingMode, WasapiError, WaveFormat, calculate_period_100ns,
};
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{
    AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED, AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_DEVICE_INVALIDATED,
};
use windows::Win32::System::Threading::{INFINITE, WaitForMultipleObjects};

pub const DEFAULT_LOOPBACK_UID: &str = "wasapi:default-render-loopback";
const DESIRED_EXCLUSIVE_PERIOD_HNS: i64 = 30_000; // ~3.0 ms

fn run_with_mta<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let hr = wasapi::initialize_mta();
    if hr == RPC_E_CHANGED_MODE {
        return thread::Builder::new()
            .name("airmic-com-mta".to_string())
            .spawn(move || {
                let inner_hr = wasapi::initialize_mta();
                let out = f();
                if inner_hr.is_ok() {
                    unsafe { wasapi::deinitialize() };
                }
                out
            })
            .expect("spawn MTA helper thread")
            .join()
            .expect("MTA helper thread panicked");
    }

    let out = f();
    if hr.is_ok() {
        unsafe { wasapi::deinitialize() };
    }
    out
}

fn stable_uid_id(uid: &str) -> u32 {
    let mut h = DefaultHasher::new();
    uid.hash(&mut h);
    (h.finish() as u32).max(1)
}

pub fn is_excluded_internal_device(friendly_name: &str, interface_name: &str) -> bool {
    let combined = format!(
        "{} {}",
        friendly_name.to_lowercase(),
        interface_name.to_lowercase()
    );
    const EXCLUDED_PATTERNS: &[&str] = &[
        "microsoft teams audio",
        "zoomaudiodevice",
        "webexmediaaudiodevice",
        "ndi audio",
        "steam streaming",
        "parsec virtual",
        "discord",
        "oculus",
        "meta quest",
        "nvidia broadcast",
        "steelseries",
        "hands-free",
    ];
    EXCLUDED_PATTERNS.iter().any(|p| combined.contains(p))
}

/// Classifies whether a Windows WASAPI render endpoint is a user-installed virtual audio bus
/// (e.g. VB-Cable, VB-Cable A–D, VoiceMeeter, Virtual Audio Cable) rather than physical speakers
/// or app-internal meeting drivers.
pub fn classify_virtual_render_device(
    friendly_name: &str,
    interface_name: &str,
    description: &str,
) -> Option<u8> {
    if is_excluded_internal_device(friendly_name, interface_name) {
        return None;
    }

    let lower_name = friendly_name.to_lowercase();
    let lower_iface = interface_name.to_lowercase();
    let lower_desc = description.to_lowercase();
    let combined = format!("{lower_name} {lower_iface} {lower_desc}");

    if lower_name.contains("cable-a input")
        || lower_name.contains("cable-b input")
        || lower_name.contains("cable-c input")
        || lower_name.contains("cable-d input")
        || lower_name.contains("hi-fi cable input")
    {
        return Some(95);
    }
    if lower_name.contains("cable input")
        && lower_iface.contains("vb-audio")
        && !lower_name.contains("cable-a")
        && !lower_name.contains("cable-b")
        && !lower_name.contains("cable-c")
        && !lower_name.contains("cable-d")
        && !lower_name.contains("hi-fi cable")
    {
        return Some(100);
    }
    if combined.contains("voicemeeter")
        && (lower_name.contains("input")
            || lower_name.contains("vaio")
            || lower_name.contains("aux"))
    {
        return Some(90);
    }
    if combined.contains("virtual audio cable")
        || (lower_name.starts_with("line ") && combined.contains("virtual audio"))
    {
        return Some(85);
    }
    if combined.contains("vb-cable") || combined.contains("vb-audio") {
        return Some(80);
    }
    if combined.contains("virtual cable")
        || combined.contains("virtual audio")
        || lower_name.contains("blackhole")
        || lower_name.contains("soundflower")
    {
        return Some(65);
    }

    None
}

/// Maps a VB-Cable / VoiceMeeter Render endpoint name (e.g. `CABLE Input (VB-Audio Virtual Cable)`)
/// to its paired Capture endpoint name (`CABLE Output (VB-Audio Virtual Cable)`).
pub fn paired_capture_name(render_friendly_name: &str) -> Option<String> {
    const PREFIXES: &[(&str, &str)] = &[
        ("cable-a input", "CABLE-A Output"),
        ("cable-b input", "CABLE-B Output"),
        ("cable-c input", "CABLE-C Output"),
        ("cable-d input", "CABLE-D Output"),
        ("hi-fi cable input", "Hi-Fi Cable Output"),
        ("cable input", "CABLE Output"),
        ("voicemeeter aux input", "VoiceMeeter Aux Output"),
        ("voicemeeter vaio3 input", "VoiceMeeter VAIO3 Output"),
        ("voicemeeter input", "VoiceMeeter Output"),
    ];
    let trimmed = render_friendly_name.trim();
    let lower = trimmed.to_lowercase();
    for (pat, replacement) in PREFIXES {
        if lower.starts_with(pat) {
            let suffix = &trimmed[pat.len()..];
            return Some(format!("{replacement}{suffix}"));
        }
    }
    None
}

fn query_render_format_info(device: &Device) -> (u32, u32) {
    if let Ok(fmt) = device.get_device_format() {
        return (
            (fmt.get_nchannels() as u32).max(1),
            fmt.get_samplespersec().max(8_000),
        );
    }
    if let Ok(client) = device.get_iaudioclient()
        && let Ok(fmt) = client.get_mixformat()
    {
        return (
            (fmt.get_nchannels() as u32).max(1),
            fmt.get_samplespersec().max(8_000),
        );
    }
    (2, TARGET_SAMPLE_RATE)
}

pub fn enumerate_virtual_devices() -> Vec<VirtualAudioDevice> {
    run_with_mta(|| {
        let Ok(enumerator) = DeviceEnumerator::new() else {
            return Vec::new();
        };
        let default_render_id = enumerator
            .get_default_device(Direction::Render)
            .ok()
            .and_then(|d| d.get_id().ok());
        let Ok(collection) = enumerator.get_device_collection(Direction::Render) else {
            return Vec::new();
        };

        let mut devices = Vec::new();
        let mut default_rate = TARGET_SAMPLE_RATE;
        let mut has_any_render = false;

        for item in &collection {
            let Ok(device) = item else {
                continue;
            };
            let Ok(uid) = device.get_id() else {
                continue;
            };
            has_any_render = true;

            let friendly = device.get_friendlyname().unwrap_or_else(|_| uid.clone());
            let iface = device.get_interface_friendlyname().unwrap_or_default();
            let desc = device.get_description().unwrap_or_default();

            if is_excluded_internal_device(&friendly, &iface) {
                continue;
            }

            let (channels, sample_rate) = query_render_format_info(&device);
            let is_default = default_render_id.as_deref() == Some(uid.as_str());
            if is_default {
                default_rate = sample_rate;
            }

            if let Some(priority) = classify_virtual_render_device(&friendly, &iface, &desc) {
                devices.push(VirtualAudioDevice {
                    id: stable_uid_id(&uid),
                    uid,
                    name: friendly,
                    manufacturer: if iface.is_empty() { desc } else { iface },
                    input_channels: channels,
                    output_channels: channels,
                    sample_rate,
                    priority,
                    is_default_output: is_default,
                });
            } else {
                let label = if is_default {
                    format!("{friendly} [Loopback · Default]")
                } else {
                    format!("{friendly} [Loopback]")
                };
                devices.push(VirtualAudioDevice {
                    id: stable_uid_id(&uid),
                    uid,
                    name: label,
                    manufacturer: if iface.is_empty() {
                        "Windows WASAPI".to_string()
                    } else {
                        iface
                    },
                    input_channels: channels,
                    output_channels: 0,
                    sample_rate,
                    priority: if is_default { 88 } else { 75 },
                    is_default_output: is_default,
                });
            }
        }

        if has_any_render {
            devices.push(VirtualAudioDevice {
                id: stable_uid_id(DEFAULT_LOOPBACK_UID),
                uid: DEFAULT_LOOPBACK_UID.to_string(),
                name: "Default System Output (WASAPI Loopback)".to_string(),
                manufacturer: "Windows WASAPI".to_string(),
                input_channels: 2,
                output_channels: 0,
                sample_rate: default_rate,
                priority: 96,
                is_default_output: false,
            });
        }

        devices.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| a.name.cmp(&b.name))
        });
        devices
    })
}

pub fn is_same_virtual_bus(a: &VirtualAudioDevice, b: &VirtualAudioDevice) -> bool {
    if a.uid == b.uid || a.id == b.id {
        return true;
    }
    if (a.is_default_output && b.uid == DEFAULT_LOOPBACK_UID)
        || (b.is_default_output && a.uid == DEFAULT_LOOPBACK_UID)
    {
        return true;
    }
    a.name.trim().eq_ignore_ascii_case(b.name.trim())
}

pub fn select_default_routing(devices: &[VirtualAudioDevice]) -> RoutingSelection {
    let chosen_output = devices.iter().find(|d| d.has_output());
    RoutingSelection {
        output_sink_uid: chosen_output.map(|d| d.uid.clone()),
        input_capture_uid: None,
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
    stop_event: Option<Arc<RtEvent>>,
    worker: Option<JoinHandle<()>>,
}

impl Default for DeviceChangeWatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl DeviceChangeWatcher {
    pub fn new() -> Self {
        let dirty = Arc::new(AtomicBool::new(false));
        let stop_event = RtEvent::new().ok().map(Arc::new);
        let worker = stop_event.as_ref().and_then(|stop| {
            let dirty_cb = dirty.clone();
            let stop_wait = stop.clone();
            thread::Builder::new()
                .name("airmic-wasapi-devwatch".to_string())
                .spawn(move || {
                    let hr = wasapi::initialize_mta();
                    if let Ok(enumerator) = DeviceEnumerator::new() {
                        let mut callbacks = DeviceEventCallbacks::new();
                        let d1 = dirty_cb.clone();
                        callbacks.set_device_added_callback(move |_| {
                            d1.store(true, Ordering::Release);
                        });
                        let d2 = dirty_cb.clone();
                        callbacks.set_device_removed_callback(move |_| {
                            d2.store(true, Ordering::Release);
                        });
                        let d3 = dirty_cb.clone();
                        callbacks.set_device_state_callback(move |_, _| {
                            d3.store(true, Ordering::Release);
                        });
                        let d4 = dirty_cb;
                        callbacks.set_default_device_callback(move |_, _, _| {
                            d4.store(true, Ordering::Release);
                        });

                        let _reg = enumerator.register_notification_callback(callbacks).ok();
                        let _ = stop_wait.wait();
                    }
                    if hr.is_ok() {
                        unsafe { wasapi::deinitialize() };
                    }
                })
                .ok()
        });

        Self {
            dirty,
            stop_event,
            worker,
        }
    }

    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }
}

impl Drop for DeviceChangeWatcher {
    fn drop(&mut self) {
        if let Some(ev) = self.stop_event.take() {
            ev.signal();
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleEncoding {
    Float32,
    Int16,
    Int24Packed,
    Int24In32,
    Int32,
}

impl SampleEncoding {
    pub fn from_wave_format(fmt: &WaveFormat) -> Result<Self> {
        let sub = fmt.get_subformat()?;
        let bits = fmt.get_bitspersample();
        let valid = fmt.get_validbitspersample();
        match (sub, bits, valid) {
            (SampleType::Float, 32, _) => Ok(Self::Float32),
            (SampleType::Int, 16, _) => Ok(Self::Int16),
            (SampleType::Int, 24, _) => Ok(Self::Int24Packed),
            (SampleType::Int, 32, 24) => Ok(Self::Int24In32),
            (SampleType::Int, 32, _) => Ok(Self::Int32),
            _ => bail!("Unsupported WASAPI sample format: {fmt}"),
        }
    }

    pub fn bytes_per_sample(self) -> usize {
        match self {
            Self::Float32 | Self::Int24In32 | Self::Int32 => 4,
            Self::Int24Packed => 3,
            Self::Int16 => 2,
        }
    }
}

#[inline]
fn write_sample_bytes(sample: f32, encoding: SampleEncoding, dst: &mut [u8]) {
    let clamped = sample.clamp(-1.0, 1.0);
    match encoding {
        SampleEncoding::Float32 => {
            dst[..4].copy_from_slice(&clamped.to_le_bytes());
        }
        SampleEncoding::Int16 => {
            let v = (clamped * 32_767.0).round() as i16;
            dst[..2].copy_from_slice(&v.to_le_bytes());
        }
        SampleEncoding::Int24Packed => {
            let v = (clamped * 8_388_607.0).round() as i32;
            let bytes = v.to_le_bytes();
            dst[..3].copy_from_slice(&bytes[..3]);
        }
        SampleEncoding::Int24In32 => {
            let v24 = (clamped * 8_388_607.0).round() as i32;
            let v32 = v24 << 8;
            dst[..4].copy_from_slice(&v32.to_le_bytes());
        }
        SampleEncoding::Int32 => {
            let v = ((clamped as f64) * 2_147_483_647.0).round() as i32;
            dst[..4].copy_from_slice(&v.to_le_bytes());
        }
    }
}

#[inline]
fn read_sample_f32(src: &[u8], encoding: SampleEncoding) -> f32 {
    match encoding {
        SampleEncoding::Float32 => f32::from_le_bytes([src[0], src[1], src[2], src[3]]),
        SampleEncoding::Int16 => {
            let v = i16::from_le_bytes([src[0], src[1]]);
            v as f32 / 32_768.0
        }
        SampleEncoding::Int24Packed => {
            let sign = if (src[2] & 0x80) != 0 { 0xFF } else { 0x00 };
            let v = i32::from_le_bytes([src[0], src[1], src[2], sign]);
            v as f32 / 8_388_608.0
        }
        SampleEncoding::Int24In32 => {
            let v = i32::from_le_bytes([src[0], src[1], src[2], src[3]]) >> 8;
            v as f32 / 8_388_608.0
        }
        SampleEncoding::Int32 => {
            let v = i32::from_le_bytes([src[0], src[1], src[2], src[3]]);
            (v as f64 / 2_147_483_648.0) as f32
        }
    }
}

pub fn encode_stereo_f32_frame(
    l: f32,
    r: f32,
    channels: usize,
    encoding: SampleEncoding,
    dst_frame: &mut [u8],
) {
    let bps = encoding.bytes_per_sample();
    if channels == 0 || dst_frame.len() < channels * bps {
        return;
    }
    dst_frame[..channels * bps].fill(0);
    if channels == 1 {
        write_sample_bytes((l + r) * 0.5, encoding, &mut dst_frame[..bps]);
    } else {
        write_sample_bytes(l, encoding, &mut dst_frame[..bps]);
        write_sample_bytes(r, encoding, &mut dst_frame[bps..bps * 2]);
    }
}

pub fn decode_frame_to_stereo_f32(
    src_frame: &[u8],
    channels: usize,
    encoding: SampleEncoding,
) -> (f32, f32) {
    let bps = encoding.bytes_per_sample();
    if channels == 0 || src_frame.len() < channels * bps {
        return (0.0, 0.0);
    }
    let l = read_sample_f32(&src_frame[..bps], encoding);
    let r = if channels >= 2 {
        read_sample_f32(&src_frame[bps..bps * 2], encoding)
    } else {
        l
    };
    (l, r)
}

#[derive(Clone, Copy)]
enum RenderStreamMode {
    Exclusive,
    LowLatencyShared,
    Shared,
}

impl RenderStreamMode {
    fn label(self) -> &'static str {
        match self {
            Self::Exclusive => "Exclusive Event-Driven",
            Self::LowLatencyShared => "IAudioClient3 Low-Latency Shared",
            Self::Shared => "Shared Event-Driven",
        }
    }
}

struct NegotiatedRender {
    client: AudioClient,
    format: WaveFormat,
    encoding: SampleEncoding,
    mode: RenderStreamMode,
}

fn try_initialize_exclusive_render(device: &Device, preferred_rate: u32) -> Result<NegotiatedRender> {
    let dev_rate = device
        .get_device_format()
        .map(|f| f.get_samplespersec())
        .unwrap_or(preferred_rate);
    let mut rates = vec![preferred_rate.max(8_000)];
    if dev_rate >= 8_000 && dev_rate != rates[0] {
        rates.push(dev_rate);
    }

    let layouts: &[(usize, usize, SampleType)] = &[
        (32, 32, SampleType::Float),
        (32, 24, SampleType::Int),
        (24, 24, SampleType::Int),
        (16, 16, SampleType::Int),
    ];

    for rate in rates {
        for &(store_bits, valid_bits, sample_type) in layouts {
            let mut client = device.get_iaudioclient()?;
            let candidate =
                WaveFormat::new(store_bits, valid_bits, sample_type, rate as usize, 2, None);
            let Ok(accepted_fmt) = client.is_supported_exclusive_with_quirks(&candidate) else {
                continue;
            };
            let Ok(encoding) = SampleEncoding::from_wave_format(&accepted_fmt) else {
                continue;
            };
            let (_def_period, min_period) = client
                .get_device_period()
                .unwrap_or((100_000, 30_000));
            let desired_period = client
                .calculate_aligned_period_near(
                    min_period.max(DESIRED_EXCLUSIVE_PERIOD_HNS),
                    Some(128),
                    &accepted_fmt,
                )
                .unwrap_or(min_period.max(DESIRED_EXCLUSIVE_PERIOD_HNS));

            let mode = StreamMode::EventsExclusive {
                period_hns: desired_period,
            };
            match client.initialize_client(&accepted_fmt, Direction::Render, mode, None) {
                Ok(()) => {
                    return Ok(NegotiatedRender {
                        client,
                        format: accepted_fmt,
                        encoding,
                        mode: RenderStreamMode::Exclusive,
                    });
                }
                Err(WasapiError::Windows(werr))
                    if werr.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED =>
                {
                    let aligned_frames_res = client.get_buffer_size();
                    // MSDN requires releasing the failed IAudioClient before reactivating for retry
                    drop(client);
                    if let Ok(aligned_frames) = aligned_frames_res {
                        let aligned_hns = calculate_period_100ns(
                            aligned_frames as i64,
                            accepted_fmt.get_samplespersec() as i64,
                        );
                        let mut retry_client = device.get_iaudioclient()?;
                        if retry_client
                            .initialize_client(
                                &accepted_fmt,
                                Direction::Render,
                                StreamMode::EventsExclusive {
                                    period_hns: aligned_hns,
                                },
                                None,
                            )
                            .is_ok()
                        {
                            return Ok(NegotiatedRender {
                                client: retry_client,
                                format: accepted_fmt,
                                encoding,
                                mode: RenderStreamMode::Exclusive,
                            });
                        }
                    }
                }
                Err(_) => continue,
            }
        }
    }

    bail!("No exclusive WASAPI render format accepted")
}

fn try_initialize_low_latency_shared_render(device: &Device) -> Result<NegotiatedRender> {
    let mut client = device.get_iaudioclient()?;
    let props_raw = AudioClientProperties::new()
        .set_category(StreamCategory::GameChat)
        .set_option(StreamOption::Raw);
    if client.set_properties(props_raw).is_err() {
        let props_basic = AudioClientProperties::new().set_category(StreamCategory::GameChat);
        let _ = client.set_properties(props_basic);
    }

    let mix_fmt = client.get_mixformat()?;
    let encoding = SampleEncoding::from_wave_format(&mix_fmt)?;
    let periods = client.get_shared_mode_engine_period(&mix_fmt)?;
    client.initialize_shared_audio_stream(&mix_fmt, TimingMode::Events, periods.min)?;

    Ok(NegotiatedRender {
        client,
        format: mix_fmt,
        encoding,
        mode: RenderStreamMode::LowLatencyShared,
    })
}

fn initialize_standard_shared_render(device: &Device) -> Result<NegotiatedRender> {
    let mut client = device.get_iaudioclient()?;
    let mix_fmt = client.get_mixformat()?;
    let (def_period, _min_period) = client.get_device_period().unwrap_or((100_000, 30_000));
    let desired_fmt = WaveFormat::new(
        32,
        32,
        SampleType::Float,
        mix_fmt.get_samplespersec() as usize,
        2,
        None,
    );

    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: def_period.max(100_000),
    };
    if client
        .initialize_client(&desired_fmt, Direction::Render, mode, None)
        .is_ok()
    {
        return Ok(NegotiatedRender {
            client,
            format: desired_fmt,
            encoding: SampleEncoding::Float32,
            mode: RenderStreamMode::Shared,
        });
    }
    drop(client);

    let mut fallback_client = device.get_iaudioclient()?;
    let encoding = SampleEncoding::from_wave_format(&mix_fmt)?;
    fallback_client.initialize_client(&mix_fmt, Direction::Render, mode, None)?;
    Ok(NegotiatedRender {
        client: fallback_client,
        format: mix_fmt,
        encoding,
        mode: RenderStreamMode::Shared,
    })
}

fn negotiate_render_client(device: &Device, preferred_rate: u32) -> Result<NegotiatedRender> {
    match try_initialize_exclusive_render(device, preferred_rate) {
        Ok(res) => Ok(res),
        Err(excl_err) => {
            tracing::debug!(
                "WASAPI Exclusive init skipped/failed ({excl_err}); trying IAudioClient3."
            );
            match try_initialize_low_latency_shared_render(device) {
                Ok(res) => Ok(res),
                Err(iac3_err) => {
                    tracing::debug!(
                        "IAudioClient3 low-latency shared skipped/failed ({iac3_err}); falling back to Shared Event-Driven."
                    );
                    initialize_standard_shared_render(device)
                }
            }
        }
    }
}

struct SinkInitAck {
    device_name: String,
    sample_rate: u32,
    ring_capacity_samples: usize,
    producer: Producer<f32>,
}

struct SinkState {
    // Drop COM render client -> audio client -> event handle in reverse dependency order
    render_client: AudioRenderClient,
    audio_client: AudioClient,
    h_event: Handle,
    buffer_frames: usize,
    channels: usize,
    block_align: usize,
    encoding: SampleEncoding,
    sample_rate: u32,
    consumer: Consumer<f32>,
}

fn run_sink_render_loop(
    mut state: SinkState,
    controls: &Arc<AudioRuntimeControls>,
    stop_event: &RtEvent,
    start_ack_tx: mpsc::SyncSender<Result<()>>,
) {
    let mut scratch = vec![0_u8; state.buffer_frames * state.block_align];
    let mut last_l = 0.0_f32;
    let mut last_r = 0.0_f32;
    let mut in_underrun = false;

    if let Ok(initial_avail) = state.audio_client.get_available_space_in_frames() {
        let frames = (initial_avail as usize).min(state.buffer_frames);
        if frames > 0 {
            let bytes = frames * state.block_align;
            scratch[..bytes].fill(0);
            let _ = state.render_client.write_to_device(&scratch[..bytes], None);
        }
    }

    if let Err(err) = state.audio_client.start_stream() {
        tracing::error!("WASAPI start_stream failed: {err}");
        let _ = start_ack_tx.send(Err(anyhow!("WASAPI render start_stream failed: {err}")));
        return;
    }
    let _ = start_ack_tx.send(Ok(()));

    let handles = [state.h_event.as_handle(), stop_event.as_handle()];
    let sample_rate_f = state.sample_rate.max(8_000) as f32;

    loop {
        let wait = unsafe { WaitForMultipleObjects(&handles, false, 200) };
        if wait.0 == WAIT_OBJECT_0.0 + 1 {
            break;
        }
        if wait == WAIT_TIMEOUT {
            // Do not call write_to_device without h_event in Exclusive Event-Driven mode
            continue;
        }
        if wait != WAIT_OBJECT_0 {
            break;
        }

        let avail = match state.audio_client.get_available_space_in_frames() {
            Ok(a) => a as usize,
            Err(WasapiError::Windows(werr)) if werr.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                tracing::warn!("WASAPI render device invalidated; stopping sink loop.");
                break;
            }
            Err(_) => break,
        };

        let frames = avail.min(state.buffer_frames);
        if frames == 0 {
            continue;
        }

        let buffered_frames_before = state.consumer.slots() / 2;
        let fill_ms = (buffered_frames_before as f32 * 1000.0) / sample_rate_f;
        controls.store_buffer_fill_ms(fill_ms);

        let mut sum_sq = 0.0_f32;
        let mut had_underrun = false;

        for f in 0..frames {
            let (l, r) = match (state.consumer.pop(), state.consumer.pop()) {
                (Ok(lv), Ok(rv)) => {
                    in_underrun = false;
                    last_l = lv;
                    last_r = rv;
                    (lv, rv)
                }
                _ => {
                    if !in_underrun {
                        in_underrun = true;
                        had_underrun = true;
                    }
                    last_l *= 0.94;
                    last_r *= 0.94;
                    (last_l, last_r)
                }
            };

            let off = f * state.block_align;
            encode_stereo_f32_frame(
                l,
                r,
                state.channels,
                state.encoding,
                &mut scratch[off..off + state.block_align],
            );
            sum_sq += 0.5 * (l * l + r * r);
        }

        if let Err(err) = state
            .render_client
            .write_to_device(&scratch[..frames * state.block_align], None)
        {
            tracing::warn!("WASAPI write_to_device failed: {err}");
            break;
        }

        if had_underrun {
            controls.inc_underruns();
        }
        let rms = (sum_sq / (frames as f32)).sqrt();
        controls.store_incoming_vu(rms);
    }

    let _ = state.audio_client.stop_stream();
    controls.clear_incoming_vu();
    controls.store_buffer_fill_ms(0.0);
}

/// Windows 11 (`x64` & `ARM64`) WASAPI Virtual Sink (`Exclusive Event-Driven` → `IAudioClient3` → `Shared`).
pub struct WasapiVirtualSink {
    controls: Arc<AudioRuntimeControls>,
    device_name: String,
    device_sample_rate: u32,
    producer: Option<Producer<f32>>,
    ring_capacity_samples: usize,
    start_event: Option<Arc<RtEvent>>,
    stop_event: Option<Arc<RtEvent>>,
    start_ack_rx: Option<mpsc::Receiver<Result<()>>>,
    worker: Option<JoinHandle<()>>,
    is_running: bool,
}

impl WasapiVirtualSink {
    pub fn new(controls: Arc<AudioRuntimeControls>) -> Self {
        Self {
            controls,
            device_name: String::new(),
            device_sample_rate: TARGET_SAMPLE_RATE,
            producer: None,
            ring_capacity_samples: 0,
            start_event: None,
            stop_event: None,
            start_ack_rx: None,
            worker: None,
            is_running: false,
        }
    }

    fn cleanup(&mut self) {
        self.stop();
        if let Some(ev) = self.stop_event.take() {
            ev.signal();
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        self.start_event = None;
        self.start_ack_rx = None;
        self.producer = None;
        self.ring_capacity_samples = 0;
    }
}

impl AudioSink for WasapiVirtualSink {
    fn initialize(&mut self, sample_rate: u32, target_device_uid: Option<&str>) -> Result<()> {
        self.cleanup();

        let virtual_devices = enumerate_virtual_devices();
        let outputs: Vec<&VirtualAudioDevice> =
            virtual_devices.iter().filter(|d| d.has_output()).collect();
        if outputs.is_empty() {
            bail!("No virtual audio output sink found. Install VB-Cable and try again.");
        }

        let target = if let Some(uid) = target_device_uid {
            outputs
                .iter()
                .find(|d| d.uid == uid)
                .copied()
                .ok_or_else(|| anyhow!("Selected virtual output device '{uid}' is no longer available."))?
        } else {
            outputs[0]
        };

        let target_uid = target.uid.clone();
        let target_name = target.name.clone();
        let start_event = Arc::new(RtEvent::new()?);
        let stop_event = Arc::new(RtEvent::new()?);
        let start_worker = start_event.clone();
        let stop_worker = stop_event.clone();
        let controls = self.controls.clone();
        let (ack_tx, ack_rx) = mpsc::sync_channel::<Result<SinkInitAck>>(1);
        let (start_ack_tx, start_ack_rx) = mpsc::sync_channel::<Result<()>>(1);

        let worker = thread::Builder::new()
            .name("airmic-wasapi-sink".to_string())
            .spawn(move || {
                let hr = wasapi::initialize_mta();
                let _qos = AudioThreadQosGuard::enter(None);

                let setup = (|| -> Result<(SinkState, SinkInitAck)> {
                    let enumerator = DeviceEnumerator::new()?;
                    let device = enumerator.get_device(&target_uid)?;
                    if device.get_direction() != Direction::Render {
                        bail!("Target endpoint '{target_name}' is not a render device.");
                    }

                    let negotiated = negotiate_render_client(&device, sample_rate)?;
                    let h_event = negotiated.client.set_get_eventhandle()?;
                    let buffer_frames = negotiated.client.get_buffer_size()? as usize;
                    let render_client = negotiated.client.get_audiorenderclient()?;
                    let actual_rate = negotiated.format.get_samplespersec().max(8_000);
                    let channels = negotiated.format.get_nchannels().max(1) as usize;
                    let block_align = negotiated.format.get_blockalign().max(1) as usize;

                    let ring_frames = ((actual_rate as usize) * RING_BUFFER_DURATION_MS) / 1000;
                    let ring_samples = ring_frames * 2;
                    let (producer, consumer) = RingBuffer::<f32>::new(ring_samples);

                    tracing::info!(
                        "Initialized WASAPI Virtual Sink '{}' [{}] ({} Hz, {} ch, buf={}f)",
                        target_name,
                        negotiated.mode.label(),
                        actual_rate,
                        channels,
                        buffer_frames
                    );

                    Ok((
                        SinkState {
                            render_client,
                            audio_client: negotiated.client,
                            h_event,
                            buffer_frames,
                            channels,
                            block_align,
                            encoding: negotiated.encoding,
                            sample_rate: actual_rate,
                            consumer,
                        },
                        SinkInitAck {
                            device_name: target_name,
                            sample_rate: actual_rate,
                            ring_capacity_samples: ring_samples,
                            producer,
                        },
                    ))
                })();

                match setup {
                    Ok((state, ack)) => {
                        let _ = ack_tx.send(Ok(ack));
                        let gate = [start_worker.as_handle(), stop_worker.as_handle()];
                        let wait = unsafe { WaitForMultipleObjects(&gate, false, INFINITE) };
                        if wait == WAIT_OBJECT_0 {
                            run_sink_render_loop(state, &controls, &stop_worker, start_ack_tx);
                        } else {
                            drop(state);
                        }
                    }
                    Err(err) => {
                        let _ = ack_tx.send(Err(err));
                    }
                }

                if hr.is_ok() {
                    unsafe { wasapi::deinitialize() };
                }
            })?;

        let ack = ack_rx
            .recv()
            .map_err(|_| anyhow!("WASAPI sink thread terminated during initialization"))??;

        self.device_name = ack.device_name;
        self.device_sample_rate = ack.sample_rate;
        self.ring_capacity_samples = ack.ring_capacity_samples;
        self.producer = Some(ack.producer);
        self.start_event = Some(start_event);
        self.stop_event = Some(stop_event);
        self.start_ack_rx = Some(start_ack_rx);
        self.worker = Some(worker);
        self.controls.set_device_sample_rate(ack.sample_rate);
        Ok(())
    }

    fn start(&mut self) -> Result<()> {
        if self.is_running {
            return Ok(());
        }
        let start_ev = self
            .start_event
            .as_ref()
            .ok_or_else(|| anyhow!("WasapiVirtualSink is not initialized"))?;
        let start_ack_rx = self
            .start_ack_rx
            .take()
            .ok_or_else(|| anyhow!("WasapiVirtualSink must be re-initialized after stop"))?;
        start_ev.signal();
        start_ack_rx
            .recv()
            .map_err(|_| anyhow!("WASAPI sink thread terminated before start"))??;
        self.is_running = true;
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(ev) = self.stop_event.take() {
            ev.signal();
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        self.is_running = false;
        self.start_event = None;
        self.start_ack_rx = None;
        self.producer = None;
        self.controls.clear_incoming_vu();
        self.controls.store_buffer_fill_ms(0.0);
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
}

impl Drop for WasapiVirtualSink {
    fn drop(&mut self) {
        self.cleanup();
    }
}

struct NegotiatedCapture {
    client: AudioClient,
    format: WaveFormat,
    encoding: SampleEncoding,
    device_name: String,
    is_loopback: bool,
}

fn find_paired_capture_device(
    enumerator: &DeviceEnumerator,
    render_friendly_name: &str,
) -> Option<Device> {
    let target_name = paired_capture_name(render_friendly_name)?;
    let collection = enumerator.get_device_collection(Direction::Capture).ok()?;
    for item in &collection {
        let Ok(dev) = item else {
            continue;
        };
        let Ok(name) = dev.get_friendlyname() else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case(target_name.trim()) {
            return Some(dev);
        }
    }
    None
}

fn init_shared_capture_stereo_or_mix(
    mut client: AudioClient,
    retry_client_fn: impl FnOnce() -> std::result::Result<AudioClient, WasapiError>,
) -> std::result::Result<(AudioClient, WaveFormat, SampleEncoding), WasapiError> {
    let mix_fmt = client.get_mixformat()?;
    let (def_period, _min_period) = client.get_device_period().unwrap_or((100_000, 30_000));
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: def_period.max(200_000),
    };

    // Prefer stereo Float32 with autoconvert so 5.1/7.1 endpoints properly downmix Center/Surround
    let desired_fmt = WaveFormat::new(
        32,
        32,
        SampleType::Float,
        mix_fmt.get_samplespersec() as usize,
        2,
        None,
    );
    if client
        .initialize_client(&desired_fmt, Direction::Capture, mode, None)
        .is_ok()
    {
        return Ok((client, desired_fmt, SampleEncoding::Float32));
    }
    drop(client);

    let mut fallback = retry_client_fn()?;
    let encoding = SampleEncoding::from_wave_format(&mix_fmt)
        .map_err(|_| WasapiError::UnsupportedFormat)?;
    fallback.initialize_client(&mix_fmt, Direction::Capture, mode, None)?;
    Ok((fallback, mix_fmt, encoding))
}

fn open_shared_capture_stream(
    device: &Device,
) -> std::result::Result<(AudioClient, WaveFormat, SampleEncoding), WasapiError> {
    let client = device.get_iaudioclient()?;
    init_shared_capture_stereo_or_mix(client, || device.get_iaudioclient())
}

fn negotiate_capture_client(
    enumerator: &DeviceEnumerator,
    target_uid: &str,
) -> Result<NegotiatedCapture> {
    if target_uid == DEFAULT_LOOPBACK_UID {
        let client = AudioClient::new_default_device_client(Direction::Render)?;
        let (client, format, encoding) = init_shared_capture_stereo_or_mix(client, || {
            AudioClient::new_default_device_client(Direction::Render)
        })?;
        return Ok(NegotiatedCapture {
            client,
            format,
            encoding,
            device_name: "Default System Output (WASAPI Loopback)".to_string(),
            is_loopback: true,
        });
    }

    let device = enumerator.get_device(target_uid)?;
    let friendly = device
        .get_friendlyname()
        .unwrap_or_else(|_| target_uid.to_string());

    if device.get_direction() == Direction::Render {
        match open_shared_capture_stream(&device) {
            Ok((client, format, encoding)) => {
                return Ok(NegotiatedCapture {
                    client,
                    format,
                    encoding,
                    device_name: format!("{friendly} [Loopback]"),
                    is_loopback: true,
                });
            }
            Err(WasapiError::Windows(werr)) if werr.code() == AUDCLNT_E_DEVICE_IN_USE => {
                // When the virtual sink holds `CABLE Input` in Exclusive Mode during Phone Loopback Test,
                // capture from its paired `CABLE Output` Capture endpoint instead.
                if let Some(paired) = find_paired_capture_device(enumerator, &friendly) {
                    let paired_name = paired
                        .get_friendlyname()
                        .unwrap_or_else(|_| friendly.clone());
                    let (client, format, encoding) = open_shared_capture_stream(&paired)?;
                    tracing::info!(
                        "Loopback on exclusive render endpoint '{friendly}' redirected to paired capture '{paired_name}'."
                    );
                    return Ok(NegotiatedCapture {
                        client,
                        format,
                        encoding,
                        device_name: paired_name,
                        is_loopback: false,
                    });
                }
                return Err(werr.into());
            }
            Err(err) => return Err(err.into()),
        }
    }

    let (client, format, encoding) = open_shared_capture_stream(&device)?;
    Ok(NegotiatedCapture {
        client,
        format,
        encoding,
        device_name: friendly,
        is_loopback: false,
    })
}

struct SourceInitAck {
    device_name: String,
    sample_rate: u32,
    consumer: Consumer<f32>,
}

struct SourceState {
    // Drop COM capture client -> audio client -> event handle in reverse dependency order
    capture_client: AudioCaptureClient,
    audio_client: AudioClient,
    h_event: Handle,
    channels: usize,
    block_align: usize,
    encoding: SampleEncoding,
    sample_rate: u32,
    is_loopback: bool,
    producer: Producer<f32>,
}

fn push_stereo_f32_to_ring(producer: &mut Producer<f32>, stereo: &[f32]) {
    let writable = (producer.slots().min(stereo.len()) / 2) * 2;
    if writable == 0 {
        return;
    }
    if let Ok(chunk) = producer.write_chunk_uninit(writable) {
        chunk.fill_from_iter(stereo[..writable].iter().copied());
    }
}

fn run_source_capture_loop(
    mut state: SourceState,
    controls: &Arc<AudioRuntimeControls>,
    notify_event: &RtEvent,
    stop_event: &RtEvent,
    start_ack_tx: mpsc::SyncSender<Result<()>>,
) {
    if let Err(err) = state.audio_client.start_stream() {
        tracing::error!("WASAPI capture start_stream failed: {err}");
        let _ = start_ack_tx.send(Err(anyhow!("WASAPI capture start_stream failed: {err}")));
        return;
    }
    let _ = start_ack_tx.send(Ok(()));

    let max_packet_frames = (state.sample_rate as usize / 10).max(2048);
    let mut raw_scratch = vec![0_u8; max_packet_frames * state.block_align];
    let mut stereo_scratch = Vec::<f32>::with_capacity(max_packet_frames * 2);
    let idle_silence_samples = ((state.sample_rate as usize) / 100).max(80) * 2;
    let idle_silence = vec![0.0_f32; idle_silence_samples];

    let handles = [state.h_event.as_handle(), stop_event.as_handle()];
    let wait_ms = if state.is_loopback { 15 } else { 50 };
    let mut last_packet_at = Instant::now();

    loop {
        let wait = unsafe { WaitForMultipleObjects(&handles, false, wait_ms) };
        if wait.0 == WAIT_OBJECT_0.0 + 1 {
            break;
        }
        if wait == WAIT_TIMEOUT {
            if state.is_loopback && last_packet_at.elapsed() >= Duration::from_millis(30) {
                let pending = state
                    .capture_client
                    .get_next_packet_size()
                    .ok()
                    .flatten()
                    .unwrap_or(0);
                if pending == 0 {
                    push_stereo_f32_to_ring(&mut state.producer, &idle_silence);
                    controls.clear_outgoing_vu();
                    notify_event.signal();
                    continue;
                }
            } else {
                continue;
            }
        } else if wait != WAIT_OBJECT_0 {
            break;
        }

        let mut captured_any = false;
        let mut sum_sq = 0.0_f32;
        let mut total_frames = 0_usize;

        loop {
            let next_frames = match state.capture_client.get_next_packet_size() {
                Ok(Some(0)) => break,
                Ok(Some(n)) => n as usize,
                Ok(None) => 0,
                Err(WasapiError::Windows(werr)) if werr.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                    tracing::warn!("WASAPI capture device invalidated; stopping source loop.");
                    let _ = state.audio_client.stop_stream();
                    controls.clear_outgoing_vu();
                    return;
                }
                Err(_) => break,
            };

            let need_bytes = next_frames.max(1) * state.block_align;
            if raw_scratch.len() < need_bytes {
                raw_scratch.resize(need_bytes, 0);
            }
            let slice_len = if next_frames > 0 {
                need_bytes
            } else {
                raw_scratch.len()
            };

            match state
                .capture_client
                .read_from_device(&mut raw_scratch[..slice_len])
            {
                Ok((0, _)) => break,
                Ok((frames_read, info)) => {
                    let frames = frames_read as usize;
                    stereo_scratch.clear();
                    stereo_scratch.reserve(frames * 2);
                    if info.flags.silent {
                        stereo_scratch.resize(frames * 2, 0.0);
                    } else {
                        for f in 0..frames {
                            let off = f * state.block_align;
                            let (l, r) = decode_frame_to_stereo_f32(
                                &raw_scratch[off..off + state.block_align],
                                state.channels,
                                state.encoding,
                            );
                            sum_sq += 0.5 * (l * l + r * r);
                            stereo_scratch.push(l);
                            stereo_scratch.push(r);
                        }
                    }
                    push_stereo_f32_to_ring(&mut state.producer, &stereo_scratch);
                    total_frames += frames;
                    captured_any = true;
                }
                Err(WasapiError::Windows(werr)) if werr.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                    let _ = state.audio_client.stop_stream();
                    controls.clear_outgoing_vu();
                    return;
                }
                Err(_) => break,
            }
        }

        if captured_any && total_frames > 0 {
            last_packet_at = Instant::now();
            let rms = (sum_sq / (total_frames as f32)).sqrt();
            controls.store_outgoing_vu(rms);
            notify_event.signal();
        }
    }

    let _ = state.audio_client.stop_stream();
    controls.clear_outgoing_vu();
}

/// Windows 11 WASAPI Loopback & Capture Source.
pub struct WasapiVirtualSource {
    controls: Arc<AudioRuntimeControls>,
    device_name: String,
    device_sample_rate: u32,
    consumer: Option<Consumer<f32>>,
    notify_event: Arc<RtEvent>,
    start_event: Option<Arc<RtEvent>>,
    stop_event: Option<Arc<RtEvent>>,
    start_ack_rx: Option<mpsc::Receiver<Result<()>>>,
    worker: Option<JoinHandle<()>>,
    is_running: bool,
}

impl WasapiVirtualSource {
    pub fn new(controls: Arc<AudioRuntimeControls>) -> Self {
        Self {
            controls,
            device_name: String::new(),
            device_sample_rate: TARGET_SAMPLE_RATE,
            consumer: None,
            notify_event: Arc::new(RtEvent::new().expect("create win32 RtEvent")),
            start_event: None,
            stop_event: None,
            start_ack_rx: None,
            worker: None,
            is_running: false,
        }
    }

    fn cleanup(&mut self) {
        self.stop();
        if let Some(ev) = self.stop_event.take() {
            ev.signal();
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        self.start_event = None;
        self.start_ack_rx = None;
        self.consumer = None;
    }
}

impl AudioSource for WasapiVirtualSource {
    fn initialize(&mut self, target_device_uid: &str) -> Result<()> {
        self.cleanup();

        let target_uid = target_device_uid.to_string();
        let start_event = Arc::new(RtEvent::new()?);
        let stop_event = Arc::new(RtEvent::new()?);
        let notify_event = self.notify_event.clone();
        let start_worker = start_event.clone();
        let stop_worker = stop_event.clone();
        let controls = self.controls.clone();
        let (ack_tx, ack_rx) = mpsc::sync_channel::<Result<SourceInitAck>>(1);
        let (start_ack_tx, start_ack_rx) = mpsc::sync_channel::<Result<()>>(1);

        let worker = thread::Builder::new()
            .name("airmic-wasapi-source".to_string())
            .spawn(move || {
                let hr = wasapi::initialize_mta();
                let _qos = AudioThreadQosGuard::enter(None);

                let setup = (|| -> Result<(SourceState, SourceInitAck)> {
                    let enumerator = DeviceEnumerator::new()?;
                    let negotiated = negotiate_capture_client(&enumerator, &target_uid)?;
                    let h_event = negotiated.client.set_get_eventhandle()?;
                    let capture_client = negotiated.client.get_audiocaptureclient()?;
                    let actual_rate = negotiated.format.get_samplespersec().max(8_000);
                    let channels = negotiated.format.get_nchannels().max(1) as usize;
                    let block_align = negotiated.format.get_blockalign().max(1) as usize;

                    let ring_frames = ((actual_rate as usize) * RING_BUFFER_DURATION_MS) / 1000;
                    let (producer, consumer) = RingBuffer::<f32>::new(ring_frames * 2);

                    tracing::info!(
                        "Initialized WASAPI Virtual Source '{}' (loopback={}, {} Hz, {} ch)",
                        negotiated.device_name,
                        negotiated.is_loopback,
                        actual_rate,
                        channels
                    );

                    let device_name = negotiated.device_name;
                    Ok((
                        SourceState {
                            capture_client,
                            audio_client: negotiated.client,
                            h_event,
                            channels,
                            block_align,
                            encoding: negotiated.encoding,
                            sample_rate: actual_rate,
                            is_loopback: negotiated.is_loopback,
                            producer,
                        },
                        SourceInitAck {
                            device_name,
                            sample_rate: actual_rate,
                            consumer,
                        },
                    ))
                })();

                match setup {
                    Ok((state, ack)) => {
                        let _ = ack_tx.send(Ok(ack));
                        let gate = [start_worker.as_handle(), stop_worker.as_handle()];
                        let wait = unsafe { WaitForMultipleObjects(&gate, false, INFINITE) };
                        if wait == WAIT_OBJECT_0 {
                            run_source_capture_loop(
                                state,
                                &controls,
                                &notify_event,
                                &stop_worker,
                                start_ack_tx,
                            );
                        } else {
                            drop(state);
                        }
                    }
                    Err(err) => {
                        let _ = ack_tx.send(Err(err));
                    }
                }

                if hr.is_ok() {
                    unsafe { wasapi::deinitialize() };
                }
            })?;

        let ack = ack_rx
            .recv()
            .map_err(|_| anyhow!("WASAPI source thread terminated during initialization"))??;

        self.device_name = ack.device_name;
        self.device_sample_rate = ack.sample_rate;
        self.consumer = Some(ack.consumer);
        self.start_event = Some(start_event);
        self.stop_event = Some(stop_event);
        self.start_ack_rx = Some(start_ack_rx);
        self.worker = Some(worker);
        Ok(())
    }

    fn start(&mut self) -> Result<()> {
        if self.is_running {
            return Ok(());
        }
        let start_ev = self
            .start_event
            .as_ref()
            .ok_or_else(|| anyhow!("WasapiVirtualSource is not initialized"))?;
        let start_ack_rx = self
            .start_ack_rx
            .take()
            .ok_or_else(|| anyhow!("WasapiVirtualSource must be re-initialized after stop"))?;
        start_ev.signal();
        start_ack_rx
            .recv()
            .map_err(|_| anyhow!("WASAPI source thread terminated before start"))??;
        self.is_running = true;
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(ev) = self.stop_event.take() {
            ev.signal();
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        self.is_running = false;
        self.start_event = None;
        self.start_ack_rx = None;
        self.consumer = None;
        self.controls.clear_outgoing_vu();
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
        let _ = self.notify_event.wait_timeout(timeout);
    }

    fn device_sample_rate(&self) -> u32 {
        self.device_sample_rate
    }

    fn device_name(&self) -> &str {
        &self.device_name
    }
}

impl Drop for WasapiVirtualSource {
    fn drop(&mut self) {
        self.cleanup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_virtual_cables_and_excludes_physical_and_meeting_drivers() {
        assert_eq!(
            classify_virtual_render_device(
                "CABLE Input (VB-Audio Virtual Cable)",
                "VB-Audio Virtual Cable",
                "Speakers"
            ),
            Some(100)
        );
        assert_eq!(
            classify_virtual_render_device(
                "CABLE-B Input (VB-Audio Cable B)",
                "VB-Audio Cable B",
                "Speakers"
            ),
            Some(95)
        );
        assert_eq!(
            classify_virtual_render_device(
                "VoiceMeeter Input (VB-Audio VoiceMeeter VAIO)",
                "VB-Audio VoiceMeeter VAIO",
                "Speakers"
            ),
            Some(90)
        );
        assert_eq!(
            classify_virtual_render_device(
                "Line 1 (Virtual Audio Cable)",
                "Virtual Audio Cable",
                "Speakers"
            ),
            Some(85)
        );
        assert_eq!(
            classify_virtual_render_device(
                "Speakers (Realtek High Definition Audio)",
                "High Definition Audio Device",
                "Speakers"
            ),
            None
        );
        assert_eq!(
            classify_virtual_render_device(
                "Headphones (AirPods Pro Hands-Free AG Audio)",
                "Bluetooth",
                "Headphones"
            ),
            None
        );
        assert_eq!(
            classify_virtual_render_device(
                "Microsoft Teams Audio",
                "Microsoft Teams Audio",
                "Speakers"
            ),
            None
        );
        assert_eq!(
            classify_virtual_render_device(
                "Speakers (NVIDIA Broadcast)",
                "NVIDIA Broadcast",
                "Speakers"
            ),
            None
        );
    }

    #[test]
    fn maps_vb_cable_and_voicemeeter_input_to_paired_output() {
        assert_eq!(
            paired_capture_name("CABLE Input (VB-Audio Virtual Cable)").as_deref(),
            Some("CABLE Output (VB-Audio Virtual Cable)")
        );
        assert_eq!(
            paired_capture_name("CABLE-B Input (VB-Audio Cable B)").as_deref(),
            Some("CABLE-B Output (VB-Audio Cable B)")
        );
        assert_eq!(
            paired_capture_name("VoiceMeeter Input (VB-Audio VoiceMeeter VAIO)").as_deref(),
            Some("VoiceMeeter Output (VB-Audio VoiceMeeter VAIO)")
        );
        assert_eq!(paired_capture_name("Speakers (Realtek)"), None);
    }

    #[test]
    fn routing_blocks_self_feedback_and_allows_default_loopback() {
        let mut cable_a = VirtualAudioDevice {
            id: 1,
            uid: "cable-a".to_string(),
            name: "CABLE Input (VB-Audio Virtual Cable)".to_string(),
            manufacturer: "VB-Audio".to_string(),
            input_channels: 2,
            output_channels: 2,
            sample_rate: 48_000,
            priority: 100,
            is_default_output: false,
        };
        let default_lb = VirtualAudioDevice {
            id: 2,
            uid: DEFAULT_LOOPBACK_UID.to_string(),
            name: "Default System Output (WASAPI Loopback)".to_string(),
            manufacturer: "Windows WASAPI".to_string(),
            input_channels: 2,
            output_channels: 0,
            sample_rate: 48_000,
            priority: 96,
            is_default_output: false,
        };

        let devs = vec![cable_a.clone(), default_lb.clone()];
        let defaults = select_default_routing(&devs);
        assert_eq!(defaults.output_sink_uid.as_deref(), Some("cable-a"));
        assert_eq!(defaults.input_capture_uid, None);

        let blocked = sanitize_routing_selection(&devs, Some("cable-a"), Some("cable-a"));
        assert_eq!(blocked.input_capture_uid, None);

        let allowed = sanitize_routing_selection(&devs, Some("cable-a"), Some(DEFAULT_LOOPBACK_UID));
        assert_eq!(
            allowed.input_capture_uid.as_deref(),
            Some(DEFAULT_LOOPBACK_UID)
        );

        // When the virtual sink IS Windows' default playback device, default loopback must be blocked
        cable_a.is_default_output = true;
        let devs_with_default_sink = vec![cable_a, default_lb];
        let blocked_loopback = sanitize_routing_selection(
            &devs_with_default_sink,
            Some("cable-a"),
            Some(DEFAULT_LOOPBACK_UID),
        );
        assert_eq!(blocked_loopback.input_capture_uid, None);
    }

    #[test]
    fn pcm_encode_decode_roundtrip_across_wasapi_formats() {
        for encoding in [
            SampleEncoding::Float32,
            SampleEncoding::Int16,
            SampleEncoding::Int24Packed,
            SampleEncoding::Int24In32,
            SampleEncoding::Int32,
        ] {
            let channels = 2usize;
            let mut frame = vec![0_u8; channels * encoding.bytes_per_sample()];
            encode_stereo_f32_frame(0.5, -0.25, channels, encoding, &mut frame);
            let (l, r) = decode_frame_to_stereo_f32(&frame, channels, encoding);
            assert!((l - 0.5).abs() < 1e-3, "left mismatch for {encoding:?}: {l}");
            assert!(
                (r - (-0.25)).abs() < 1e-3,
                "right mismatch for {encoding:?}: {r}"
            );

            // Mono downmix + decode
            let mut mono_frame = vec![0_u8; encoding.bytes_per_sample()];
            encode_stereo_f32_frame(0.6, 0.2, 1, encoding, &mut mono_frame);
            let (ml, mr) = decode_frame_to_stereo_f32(&mono_frame, 1, encoding);
            assert!((ml - 0.4).abs() < 1e-3);
            assert!((mr - 0.4).abs() < 1e-3);
        }
    }
}
