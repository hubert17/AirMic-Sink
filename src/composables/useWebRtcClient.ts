import type {
  AudioInputDevice,
  AudioPreset,
  IceServerEntry,
  ReceiverTelemetrySnapshot,
} from '@/types/airmic';

export interface PresetMediaConfig {
  channels: number;
  bitrateBps: number;
  ptimeMs: number;
  echoCancellation: boolean;
  noiseSuppression: boolean;
  autoGainControl: boolean;
  useFec: boolean;
}

export const PRESET_CONFIGS: Record<AudioPreset, PresetMediaConfig> = {
  studioVoice: {
    channels: 1,
    bitrateBps: 48_000,
    ptimeMs: 20,
    echoCancellation: true,
    noiseSuppression: true,
    autoGainControl: true,
    useFec: true,
  },
  ultraLowLan: {
    channels: 1,
    bitrateBps: 48_000,
    ptimeMs: 10,
    echoCancellation: true,
    noiseSuppression: false,
    autoGainControl: true,
    useFec: true,
  },
  travelResilient: {
    channels: 1,
    bitrateBps: 24_000,
    ptimeMs: 20,
    echoCancellation: true,
    noiseSuppression: true,
    autoGainControl: true,
    useFec: true,
  },
  musicHiFi: {
    channels: 2,
    bitrateBps: 128_000,
    ptimeMs: 20,
    echoCancellation: false,
    noiseSuppression: false,
    autoGainControl: false,
    useFec: false,
  },
};

export function formatPasscodeInput(previous: string, rawNext: string): string {
  const cleanNext = rawNext
    .replace(/[^A-Za-z0-9]/g, '')
    .toUpperCase()
    .slice(0, 8);
  const isDeleting = rawNext.length < previous.length;

  if (isDeleting) {
    if (
      previous.length === 5 &&
      previous.endsWith('-') &&
      rawNext === previous.slice(0, 4)
    ) {
      return cleanNext.slice(0, 3);
    }
    if (cleanNext.length <= 4) {
      return cleanNext;
    }
    return `${cleanNext.slice(0, 4)}-${cleanNext.slice(4)}`;
  }

  if (cleanNext.length < 4) {
    return cleanNext;
  }
  if (cleanNext.length === 4) {
    return `${cleanNext}-`;
  }
  return `${cleanNext.slice(0, 4)}-${cleanNext.slice(4)}`;
}

export function extractAndScrubPasscodeHash(loc: Location = window.location): string | null {
  const hash = loc.hash || '';
  if (!hash.startsWith('#')) return null;
  const params = new URLSearchParams(hash.slice(1));
  const key = params.get('key');
  if (key && key.trim().length > 0) {
    try {
      window.history.replaceState(null, '', loc.pathname + loc.search);
    } catch {
      // Ignore in non-browser tests
    }
    return key.trim();
  }
  return null;
}

export function deriveWebSocketUrl(loc: Location = window.location): string {
  const scheme = loc.protocol === 'https:' ? 'wss:' : 'ws:';
  return `${scheme}//${loc.host}/ws`;
}

export function isBluetoothMicLabel(label: string): boolean {
  const lower = label.toLowerCase();
  return (
    lower.includes('airpods') ||
    lower.includes('bluetooth') ||
    lower.includes('hands-free') ||
    lower.includes('hfp') ||
    lower.includes('headset') ||
    lower.includes('buds') ||
    lower.includes('bose') ||
    lower.includes('sony wh-') ||
    lower.includes('sony wf-')
  );
}

export function rewriteSdpOpusFmtp(sdp: string, preset: AudioPreset): string {
  const cfg = PRESET_CONFIGS[preset];
  const match = sdp.match(/a=rtpmap:(\d+)\s+opus\/48000\/2/i);
  if (!match) return sdp;
  const pt = match[1];
  const stereo = cfg.channels === 2 ? 1 : 0;
  const fec = cfg.useFec ? 1 : 0;
  const cbr = preset === 'travelResilient' ? 1 : 0;
  const params = `minptime=${cfg.ptimeMs};ptime=${cfg.ptimeMs};useinbandfec=${fec};stereo=${stereo};sprop-stereo=${stereo};usedtx=0;cbr=${cbr};maxaveragebitrate=${cfg.bitrateBps};maxplaybackrate=48000;sprop-maxcapturerate=48000`;

  const fmtpRe = new RegExp(`a=fmtp:${pt}\\s+.*`);
  if (fmtpRe.test(sdp)) {
    return sdp.replace(fmtpRe, `a=fmtp:${pt} ${params}`);
  }
  const rtpmapRe = new RegExp(`a=rtpmap:${pt}\\s+opus\\/48000\\/2`, 'i');
  return sdp.replace(rtpmapRe, `a=rtpmap:${pt} opus/48000/2\r\na=fmtp:${pt} ${params}`);
}

export interface WebRtcCallbacks {
  onSignalingState: (state: 'disconnected' | 'connecting' | 'connected') => void;
  onWebRtcState: (state: string) => void;
  onError: (msg: string) => void;
  onLocalVu: (vu: number) => void;
  onRemoteTelemetry: (snap: ReceiverTelemetrySnapshot) => void;
  onReturnAudioActive: (active: boolean) => void;
  onLatencyProbeResult: (rttMs: number) => void;
}

export class WebRtcMicClient {
  private ws: WebSocket | null = null;
  private pc: RTCPeerConnection | null = null;
  private dc: RTCDataChannel | null = null;
  private localStream: MediaStream | null = null;
  private returnAudioEl: HTMLAudioElement | null = null;
  private remoteQueue: RTCIceCandidateInit[] = [];
  private meterCtx: AudioContext | null = null;
  private meterRaf = 0;
  private pingTimer = 0;
  private pingSeq = 0;
  private preset: AudioPreset = 'studioVoice';
  private isTestMode = false;
  private iceRestarting = false;
  private callbacks: WebRtcCallbacks;

  constructor(callbacks: WebRtcCallbacks) {
    this.callbacks = callbacks;
  }

  async listInputDevices(): Promise<AudioInputDevice[]> {
    let devices = await navigator.mediaDevices.enumerateDevices();
    const hasLabels = devices.some((d) => d.kind === 'audioinput' && d.label);
    if (!hasLabels) {
      const tmp = await navigator.mediaDevices.getUserMedia({ audio: true });
      tmp.getTracks().forEach((t) => t.stop());
      devices = await navigator.mediaDevices.enumerateDevices();
    }
    return devices
      .filter((d) => d.kind === 'audioinput')
      .map((d) => ({
        deviceId: d.deviceId,
        label: d.label || `Microphone (${d.deviceId.slice(0, 6)})`,
        isBluetoothSuspect: isBluetoothMicLabel(d.label || ''),
      }));
  }

  async start(
    passcode: string,
    deviceId: string | null,
    preset: AudioPreset,
    isTestMode: boolean,
  ): Promise<void> {
    this.preset = preset;
    this.isTestMode = isTestMode;
    this.callbacks.onSignalingState('connecting');

    // 1. Capture microphone with preset constraints
    this.localStream = await navigator.mediaDevices.getUserMedia(
      this.buildConstraints(deviceId, preset),
    );
    this.startLocalVuMeter(this.localStream);

    // 2. Fetch ICE servers (includes STUN + optional ephemeral Cloudflare TURN)
    const iceResp = await fetch('/api/ice-servers', {
      headers: { 'x-airmic-passcode': passcode },
    });
    if (!iceResp.ok) {
      this.stop();
      throw new Error(
        iceResp.status === 401
          ? 'Invalid passcode.'
          : iceResp.status === 429
            ? 'Too many failed attempts. Please wait a minute.'
            : `ICE config request failed (${iceResp.status})`,
      );
    }
    const iceBody = (await iceResp.json()) as { iceServers: IceServerEntry[] };

    // 3. Connect WebSocket & authenticate via first frame
    const wsUrl = deriveWebSocketUrl();
    await new Promise<void>((resolve, reject) => {
      const ws = new WebSocket(wsUrl);
      this.ws = ws;
      let settled = false;

      ws.onopen = () => {
        ws.send(JSON.stringify({ type: 'auth', passcode }));
      };

      ws.onerror = () => {
        if (!settled) {
          settled = true;
          reject(new Error('WebSocket signaling connection failed.'));
        }
      };

      ws.onclose = () => {
        this.callbacks.onSignalingState('disconnected');
        if (!settled) {
          settled = true;
          reject(new Error('Signaling connection closed.'));
        }
      };

      ws.onmessage = async (ev) => {
        try {
          const msg = JSON.parse(ev.data as string);
          if (msg.type === 'authOk') {
            settled = true;
            this.callbacks.onSignalingState('connected');
            await this.initPeerConnection(iceBody.iceServers);
            resolve();
          } else if (msg.type === 'authError') {
            settled = true;
            reject(new Error(msg.reason || 'Authentication failed.'));
            this.stop();
          } else if (msg.type === 'replaced') {
            this.callbacks.onError('Replaced by another connected device.');
            this.stop();
          } else {
            await this.handleSignalingMessage(msg);
          }
        } catch (err) {
          this.callbacks.onError(err instanceof Error ? err.message : String(err));
        }
      };
    });
  }

  private buildConstraints(deviceId: string | null, preset: AudioPreset): MediaStreamConstraints {
    const cfg = PRESET_CONFIGS[preset];
    return {
      audio: {
        ...(deviceId ? { deviceId: { exact: deviceId } } : {}),
        echoCancellation: cfg.echoCancellation,
        noiseSuppression: cfg.noiseSuppression,
        autoGainControl: cfg.autoGainControl,
        channelCount: { ideal: cfg.channels },
        sampleRate: { ideal: 48_000 },
        latency: { ideal: 0 },
      } as MediaTrackConstraints,
    };
  }

  private async initPeerConnection(iceServers: IceServerEntry[]): Promise<void> {
    const pc = new RTCPeerConnection({ iceServers: iceServers as RTCIceServer[] });
    this.pc = pc;

    if (this.localStream) {
      for (const track of this.localStream.getTracks()) {
        pc.addTrack(track, this.localStream);
      }
    }

    const dc = pc.createDataChannel('airmic-ctrl', { ordered: true });
    this.wireDataChannel(dc);

    pc.onicecandidate = (ev) => {
      if (ev.candidate && this.ws && this.ws.readyState === WebSocket.OPEN) {
        this.ws.send(
          JSON.stringify({
            type: 'candidate',
            candidate: {
              candidate: ev.candidate.candidate,
              sdpMid: ev.candidate.sdpMid ?? undefined,
              sdpMLineIndex: ev.candidate.sdpMLineIndex ?? undefined,
            },
          }),
        );
      }
    };

    pc.onconnectionstatechange = () => {
      const st = pc.connectionState;
      this.callbacks.onWebRtcState(st);
      if ((st === 'disconnected' || st === 'failed') && !this.iceRestarting) {
        void this.triggerIceRestart();
      }
    };

    pc.ontrack = (ev) => {
      this.callbacks.onReturnAudioActive(true);
      const receiver = ev.receiver as RTCRtpReceiver & {
        playoutDelayHint?: number;
        jitterBufferTarget?: number;
      };
      // Feature-detect low-latency browser playout hints (Chrome / supported Safari)
      try {
        if ('playoutDelayHint' in receiver) receiver.playoutDelayHint = 0.02;
        if ('jitterBufferTarget' in receiver) receiver.jitterBufferTarget = 20;
      } catch {
        // Ignore if read-only in browser
      }

      if (!this.returnAudioEl) {
        this.returnAudioEl = document.createElement('audio');
        this.returnAudioEl.autoplay = true;
        this.returnAudioEl.setAttribute('playsinline', '');
        document.body.appendChild(this.returnAudioEl);
      }
      this.returnAudioEl.srcObject = ev.streams[0] ?? new MediaStream([ev.track]);
      void this.returnAudioEl.play().catch(() => {});
    };

    await this.sendOffer(false);
  }

  private async sendOffer(iceRestart: boolean): Promise<void> {
    if (!this.pc || !this.ws || this.ws.readyState !== WebSocket.OPEN) return;
    const offer = await this.pc.createOffer({ iceRestart });
    offer.sdp = rewriteSdpOpusFmtp(offer.sdp ?? '', this.preset);
    await this.pc.setLocalDescription(offer);
    this.ws.send(
      JSON.stringify({
        type: 'offer',
        sdp: offer.sdp,
        preset: this.preset,
        isTest: this.isTestMode,
        iceRestart,
      }),
    );
  }

  async triggerIceRestart(): Promise<void> {
    if (!this.pc || !this.ws || this.ws.readyState !== WebSocket.OPEN) return;
    this.iceRestarting = true;
    try {
      await this.sendOffer(true);
    } finally {
      window.setTimeout(() => {
        this.iceRestarting = false;
      }, 3000);
    }
  }

  private wireDataChannel(dc: RTCDataChannel): void {
    this.dc = dc;
    dc.onopen = () => {
      this.pingTimer = window.setInterval(() => {
        if (dc.readyState === 'open') {
          this.pingSeq += 1;
          dc.send(
            JSON.stringify({
              type: 'latencyProbePing',
              id: this.pingSeq,
              sentMs: Date.now(),
            }),
          );
        }
      }, 1500);
    };
    dc.onclose = () => {
      window.clearInterval(this.pingTimer);
    };
    dc.onmessage = (ev) => {
      try {
        const msg = JSON.parse(ev.data as string);
        if (msg.type === 'receiverTelemetry') {
          this.callbacks.onRemoteTelemetry(msg as ReceiverTelemetrySnapshot);
        } else if (msg.type === 'latencyProbePong') {
          const rtt = Math.max(0, Date.now() - Number(msg.sentMs));
          this.callbacks.onLatencyProbeResult(rtt);
        }
      } catch {
        // Ignore malformed control frame
      }
    };
  }

  private async handleSignalingMessage(msg: {
    type: string;
    sdp?: string;
    candidate?: RTCIceCandidateInit;
    message?: string;
  }): Promise<void> {
    if (!this.pc) return;
    if (msg.type === 'answer' && msg.sdp) {
      await this.pc.setRemoteDescription(new RTCSessionDescription({ type: 'answer', sdp: msg.sdp }));
      await this.applySenderBitrate();
      while (this.remoteQueue.length > 0) {
        const c = this.remoteQueue.shift();
        if (c) await this.pc.addIceCandidate(new RTCIceCandidate(c));
      }
    } else if (msg.type === 'candidate' && msg.candidate) {
      if (this.pc.remoteDescription?.type) {
        await this.pc.addIceCandidate(new RTCIceCandidate(msg.candidate));
      } else {
        this.remoteQueue.push(msg.candidate);
      }
    } else if (msg.type === 'error' && msg.message) {
      this.callbacks.onError(msg.message);
    }
  }

  private async applySenderBitrate(): Promise<void> {
    if (!this.pc) return;
    const sender = this.pc.getSenders().find((s) => s.track?.kind === 'audio');
    if (!sender) return;
    try {
      const params = sender.getParameters();
      if (!params.encodings || params.encodings.length === 0) {
        params.encodings = [{}];
      }
      params.encodings[0].maxBitrate = PRESET_CONFIGS[this.preset].bitrateBps;
      await sender.setParameters(params);
    } catch {
      // Some mobile browsers ignore maxBitrate
    }
  }

  setMuted(muted: boolean): void {
    if (this.localStream) {
      for (const t of this.localStream.getAudioTracks()) {
        t.enabled = !muted;
      }
    }
    if (this.dc && this.dc.readyState === 'open') {
      this.dc.send(JSON.stringify({ type: 'setMute', muted }));
    }
  }

  async changeInputDevice(deviceId: string): Promise<void> {
    if (!this.localStream) return;
    this.localStream.getTracks().forEach((t) => t.stop());
    this.localStream = await navigator.mediaDevices.getUserMedia(
      this.buildConstraints(deviceId, this.preset),
    );
    this.startLocalVuMeter(this.localStream);
    const track = this.localStream.getAudioTracks()[0];
    if (this.pc && track) {
      const sender = this.pc.getSenders().find((s) => s.track?.kind === 'audio');
      if (sender) await sender.replaceTrack(track);
    }
  }

  private startLocalVuMeter(stream: MediaStream): void {
    cancelAnimationFrame(this.meterRaf);
    if (this.meterCtx) {
      void this.meterCtx.close();
      this.meterCtx = null;
    }
    try {
      const ctx = new AudioContext();
      this.meterCtx = ctx;
      const src = ctx.createMediaStreamSource(stream);
      const analyser = ctx.createAnalyser();
      analyser.fftSize = 256;
      src.connect(analyser);
      const data = new Float32Array(analyser.fftSize);
      const tick = () => {
        analyser.getFloatTimeDomainData(data);
        let sum = 0;
        for (let i = 0; i < data.length; i++) sum += data[i] * data[i];
        this.callbacks.onLocalVu(Math.sqrt(sum / data.length));
        this.meterRaf = requestAnimationFrame(tick);
      };
      this.meterRaf = requestAnimationFrame(tick);
    } catch {
      // Optional meter
    }
  }

  stop(): void {
    window.clearInterval(this.pingTimer);
    cancelAnimationFrame(this.meterRaf);
    if (this.meterCtx) {
      void this.meterCtx.close().catch(() => {});
      this.meterCtx = null;
    }
    this.remoteQueue = [];
    if (this.dc) {
      try {
        this.dc.close();
      } catch {
        // Ignore
      }
      this.dc = null;
    }
    if (this.ws) {
      try {
        this.ws.close();
      } catch {
        // Ignore
      }
      this.ws = null;
    }
    if (this.pc) {
      try {
        this.pc.close();
      } catch {
        // Ignore
      }
      this.pc = null;
    }
    if (this.localStream) {
      this.localStream.getTracks().forEach((t) => t.stop());
      this.localStream = null;
    }
    if (this.returnAudioEl) {
      this.returnAudioEl.pause();
      this.returnAudioEl.srcObject = null;
      this.returnAudioEl.remove();
      this.returnAudioEl = null;
    }
    this.callbacks.onLocalVu(0);
    this.callbacks.onReturnAudioActive(false);
    this.callbacks.onSignalingState('disconnected');
    this.callbacks.onWebRtcState('offline');
  }
}
