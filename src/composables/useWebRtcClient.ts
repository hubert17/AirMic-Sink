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
  returnPlayoutDelayMs: number;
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
    returnPlayoutDelayMs: 20,
  },
  ultraLowLan: {
    channels: 1,
    bitrateBps: 48_000,
    ptimeMs: 10,
    echoCancellation: true,
    noiseSuppression: false,
    autoGainControl: true,
    useFec: true,
    returnPlayoutDelayMs: 20,
  },
  travelResilient: {
    channels: 1,
    bitrateBps: 24_000,
    ptimeMs: 20,
    echoCancellation: true,
    noiseSuppression: true,
    autoGainControl: true,
    useFec: true,
    returnPlayoutDelayMs: 20,
  },
  musicHiFi: {
    channels: 2,
    bitrateBps: 128_000,
    ptimeMs: 20,
    echoCancellation: false,
    noiseSuppression: false,
    autoGainControl: false,
    useFec: false,
    returnPlayoutDelayMs: 60,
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
  const params = `minptime=${cfg.ptimeMs};useinbandfec=${fec};stereo=${stereo};sprop-stereo=${stereo};usedtx=0;cbr=${cbr};maxaveragebitrate=${cfg.bitrateBps};maxplaybackrate=48000;sprop-maxcapturerate=48000`;

  const lines = sdp.split(/\r?\n/);
  const hasTrailingEmpty = lines.length > 0 && lines[lines.length - 1] === '';
  if (hasTrailingEmpty) lines.pop();

  const fmtpRe = new RegExp(`^a=fmtp:${pt}\\s+`, 'i');
  const rtpmapRe = new RegExp(`^a=rtpmap:${pt}\\s+`, 'i');
  const hasFmtp = lines.some((l) => fmtpRe.test(l.trim()));

  const out: string[] = [];
  let inAudio = false;
  let emittedPtime = false;
  const pushPtime = () => {
    if (inAudio && !emittedPtime) {
      out.push(`a=ptime:${cfg.ptimeMs}`);
      if (cfg.ptimeMs === 10) out.push('a=maxptime:10');
      emittedPtime = true;
    }
  };

  for (const raw of lines) {
    const l = raw.trim();
    if (l.startsWith('m=')) {
      inAudio = l.startsWith('m=audio ');
    }
    if (inAudio && (l.startsWith('a=ptime:') || l.startsWith('a=maxptime:'))) {
      continue;
    }
    if (hasFmtp && fmtpRe.test(l)) {
      out.push(`a=fmtp:${pt} ${params}`);
      pushPtime();
    } else {
      out.push(l);
      if (!hasFmtp && rtpmapRe.test(l)) {
        out.push(`a=fmtp:${pt} ${params}`);
        pushPtime();
      }
    }
  }
  return out.join('\r\n') + (hasTrailingEmpty ? '\r\n' : '');
}

export interface WebRtcCallbacks {
  onSignalingState: (state: 'disconnected' | 'connecting' | 'connected') => void;
  onWebRtcState: (state: string) => void;
  onError: (msg: string) => void;
  onLocalVu: (vu: number) => void;
  onRemoteTelemetry: (snap: ReceiverTelemetrySnapshot) => void;
  onReturnAudioActive: (active: boolean) => void;
  onReturnAudioBlocked?: (blocked: boolean) => void;
  onLatencyProbeResult: (rttMs: number) => void;
  onUnexpectedClose?: () => void;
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
  private iceRestartTimer = 0;
  private awaitingAnswer = false;
  private muted = false;
  private sessionGeneration = 0;
  private signalingChain: Promise<void> = Promise.resolve();
  private callbacks: WebRtcCallbacks;

  constructor(callbacks: WebRtcCallbacks) {
    this.callbacks = callbacks;
  }

  async listInputDevices(requestPermission = false): Promise<AudioInputDevice[]> {
    if (!navigator.mediaDevices?.enumerateDevices) return [];
    let devices = await navigator.mediaDevices.enumerateDevices();
    const hasLabels = devices.some((d) => d.kind === 'audioinput' && d.label);
    if (!hasLabels && requestPermission && navigator.mediaDevices.getUserMedia) {
      const tmp = await navigator.mediaDevices.getUserMedia({ audio: true });
      tmp.getTracks().forEach((t) => t.stop());
      devices = await navigator.mediaDevices.enumerateDevices();
    }
    return devices
      .filter((d) => d.kind === 'audioinput')
      .map((d) => ({
        deviceId: d.deviceId,
        label: d.label || `Microphone (${d.deviceId.slice(0, 6) || 'default'})`,
        isBluetoothSuspect: isBluetoothMicLabel(d.label || ''),
      }));
  }

  async start(
    passcode: string,
    deviceId: string | null,
    preset: AudioPreset,
    isTestMode: boolean,
  ): Promise<void> {
    this.stop();
    const gen = ++this.sessionGeneration;
    this.preset = preset;
    this.isTestMode = isTestMode;
    this.callbacks.onSignalingState('connecting');

    // Create return <audio> element synchronously inside the tap gesture so Android Chrome
    // and iOS Safari allow playback when the remote WebRTC return track arrives asynchronously.
    this.ensureReturnAudioElement();

    // 1. Capture microphone with preset constraints
    const stream = await navigator.mediaDevices.getUserMedia(
      this.buildConstraints(deviceId, preset),
    );
    if (gen !== this.sessionGeneration) {
      stream.getTracks().forEach((t) => t.stop());
      return;
    }
    this.localStream = stream;
    for (const t of stream.getAudioTracks()) {
      t.enabled = !this.muted;
    }
    this.startLocalVuMeter(stream);

    // 2. Fetch ICE servers (includes STUN + optional ephemeral Cloudflare TURN)
    const iceResp = await fetch('/api/ice-servers', {
      headers: { 'x-airmic-passcode': passcode },
    });
    if (gen !== this.sessionGeneration) return;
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
    if (gen !== this.sessionGeneration) return;

    // 3. Connect WebSocket & authenticate via first frame
    const wsUrl = deriveWebSocketUrl();
    await new Promise<void>((resolve, reject) => {
      const ws = new WebSocket(wsUrl);
      this.ws = ws;
      let settled = false;

      const failStart = (err: Error) => {
        if (!settled) {
          settled = true;
          this.stop();
          reject(err);
        }
      };

      ws.onopen = () => {
        if (gen !== this.sessionGeneration) return;
        ws.send(JSON.stringify({ type: 'auth', passcode }));
      };

      ws.onerror = () => {
        failStart(new Error('WebSocket signaling connection failed.'));
      };

      ws.onclose = () => {
        if (gen !== this.sessionGeneration) return;
        if (!settled) {
          failStart(new Error('Signaling connection closed.'));
        } else {
          this.stop();
          this.callbacks.onUnexpectedClose?.();
        }
      };

      ws.onmessage = (ev) => {
        if (gen !== this.sessionGeneration) return;
        this.signalingChain = this.signalingChain.then(async () => {
          if (gen !== this.sessionGeneration) return;
          try {
            const msg = JSON.parse(ev.data as string);
            if (msg.type === 'authOk') {
              this.callbacks.onSignalingState('connected');
              await this.initPeerConnection(iceBody.iceServers, gen);
              if (gen !== this.sessionGeneration) {
                failStart(new Error('Session aborted.'));
                return;
              }
              settled = true;
              resolve();
            } else if (msg.type === 'authError') {
              failStart(new Error(msg.reason || 'Authentication failed.'));
            } else if (msg.type === 'replaced') {
              this.callbacks.onError('Replaced by another connected device.');
              this.stop();
              this.callbacks.onUnexpectedClose?.();
            } else {
              await this.handleSignalingMessage(msg, gen);
            }
          } catch (err) {
            const e = err instanceof Error ? err : new Error(String(err));
            if (!settled) {
              failStart(e);
            } else {
              this.callbacks.onError(e.message);
            }
          }
        });
      };
    });
  }

  private buildConstraints(deviceId: string | null, preset: AudioPreset): MediaStreamConstraints {
    const cfg = PRESET_CONFIGS[preset];
    return {
      audio: {
        ...(deviceId ? { deviceId: { ideal: deviceId } } : {}),
        echoCancellation: cfg.echoCancellation,
        noiseSuppression: cfg.noiseSuppression,
        autoGainControl: cfg.autoGainControl,
        channelCount: { ideal: cfg.channels },
        sampleRate: { ideal: 48_000 },
        latency: { ideal: 0 },
      } as MediaTrackConstraints,
    };
  }

  private async initPeerConnection(iceServers: IceServerEntry[], gen: number): Promise<void> {
    if (gen !== this.sessionGeneration) return;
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
      if (gen !== this.sessionGeneration) return;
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
      if (gen !== this.sessionGeneration) return;
      const st = pc.connectionState;
      this.callbacks.onWebRtcState(st);
      if ((st === 'disconnected' || st === 'failed') && !this.iceRestarting) {
        void this.triggerIceRestart().catch((err) => {
          this.callbacks.onError(err instanceof Error ? err.message : String(err));
        });
      }
    };

    pc.ontrack = (ev) => {
      if (gen !== this.sessionGeneration) return;
      this.callbacks.onReturnAudioActive(true);
      const receiver = ev.receiver as RTCRtpReceiver & {
        playoutDelayHint?: number;
        jitterBufferTarget?: number;
      };
      // Feature-detect low-latency browser playout hints (Chrome / supported Safari)
      const targetMs = PRESET_CONFIGS[this.preset].returnPlayoutDelayMs;
      try {
        if ('playoutDelayHint' in receiver) receiver.playoutDelayHint = targetMs / 1000;
        if ('jitterBufferTarget' in receiver) receiver.jitterBufferTarget = targetMs;
      } catch {
        // Ignore if read-only in browser
      }

      const el = this.ensureReturnAudioElement();
      el.srcObject = ev.streams[0] ?? new MediaStream([ev.track]);
      ev.track.onunmute = () => {
        if (gen === this.sessionGeneration) {
          void this.attemptReturnAudioPlay(gen);
        }
      };
      void this.attemptReturnAudioPlay(gen);
    };

    await this.sendOffer(false, gen);
  }

  private async sendOffer(iceRestart: boolean, gen = this.sessionGeneration): Promise<void> {
    const pc = this.pc;
    const ws = this.ws;
    if (!pc || !ws || ws.readyState !== WebSocket.OPEN || gen !== this.sessionGeneration) return;
    this.awaitingAnswer = true;
    const offer = await pc.createOffer({ iceRestart });
    if (gen !== this.sessionGeneration || this.pc !== pc) return;
    offer.sdp = rewriteSdpOpusFmtp(offer.sdp ?? '', this.preset);
    await pc.setLocalDescription(offer);
    if (gen !== this.sessionGeneration || this.ws !== ws || ws.readyState !== WebSocket.OPEN) return;
    ws.send(
      JSON.stringify({
        type: 'offer',
        sdp: offer.sdp,
        preset: this.preset,
        isTest: this.isTestMode,
        iceRestart,
      }),
    );
  }

  private ensureReturnAudioElement(): HTMLAudioElement {
    if (!this.returnAudioEl) {
      const el = document.createElement('audio');
      el.autoplay = true;
      el.muted = false;
      (el as HTMLAudioElement & { playsInline?: boolean }).playsInline = true;
      el.setAttribute('playsinline', '');
      document.body.appendChild(el);
      this.returnAudioEl = el;
    } else {
      this.returnAudioEl.muted = false;
    }
    return this.returnAudioEl;
  }

  private async attemptReturnAudioPlay(gen: number): Promise<boolean> {
    const el = this.returnAudioEl;
    if (!el || gen !== this.sessionGeneration) return false;
    try {
      await el.play();
      if (gen === this.sessionGeneration) {
        this.callbacks.onReturnAudioBlocked?.(false);
      }
      return true;
    } catch {
      if (gen === this.sessionGeneration) {
        this.callbacks.onReturnAudioBlocked?.(true);
      }
      return false;
    }
  }

  async resumeReturnAudio(): Promise<boolean> {
    return this.attemptReturnAudioPlay(this.sessionGeneration);
  }

  async triggerIceRestart(): Promise<void> {
    if (!this.pc || !this.ws || this.ws.readyState !== WebSocket.OPEN) return;
    this.iceRestarting = true;
    window.clearTimeout(this.iceRestartTimer);
    try {
      await this.sendOffer(true);
    } finally {
      const gen = this.sessionGeneration;
      this.iceRestartTimer = window.setTimeout(() => {
        if (gen === this.sessionGeneration) {
          this.iceRestarting = false;
        }
      }, 3000);
    }
  }

  private wireDataChannel(dc: RTCDataChannel): void {
    this.dc = dc;
    dc.onopen = () => {
      if (this.dc !== dc) return;
      // Sync initial mute / PTT state once DataChannel becomes ready
      dc.send(JSON.stringify({ type: 'setMute', muted: this.muted }));
      window.clearInterval(this.pingTimer);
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

  private async handleSignalingMessage(
    msg: {
      type: string;
      sdp?: string;
      candidate?: RTCIceCandidateInit;
      message?: string;
    },
    gen: number,
  ): Promise<void> {
    const pc = this.pc;
    if (!pc || gen !== this.sessionGeneration) return;
    if (msg.type === 'answer' && msg.sdp) {
      await pc.setRemoteDescription(new RTCSessionDescription({ type: 'answer', sdp: msg.sdp }));
      if (gen !== this.sessionGeneration || this.pc !== pc) return;
      this.awaitingAnswer = false;
      await this.applySenderBitrate();
      while (this.remoteQueue.length > 0 && gen === this.sessionGeneration && this.pc === pc) {
        const c = this.remoteQueue.shift();
        if (c) {
          try {
            await pc.addIceCandidate(new RTCIceCandidate(c));
          } catch {
            // Ignore stale candidate across ICE generations
          }
        }
      }
    } else if (msg.type === 'candidate' && msg.candidate) {
      if (pc.remoteDescription?.type && !this.awaitingAnswer) {
        try {
          await pc.addIceCandidate(new RTCIceCandidate(msg.candidate));
        } catch {
          // Ignore invalid/stale ICE candidate
        }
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
    this.muted = muted;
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
    const gen = this.sessionGeneration;
    const prevStream = this.localStream;
    const nextStream = await navigator.mediaDevices.getUserMedia(
      this.buildConstraints(deviceId, this.preset),
    );
    if (gen !== this.sessionGeneration) {
      nextStream.getTracks().forEach((t) => t.stop());
      return;
    }
    const track = nextStream.getAudioTracks()[0];
    if (track) {
      track.enabled = !this.muted;
    }
    if (this.pc && track) {
      const sender = this.pc.getSenders().find((s) => s.track?.kind === 'audio');
      if (sender) await sender.replaceTrack(track);
    }
    this.localStream = nextStream;
    this.startLocalVuMeter(nextStream);
    prevStream.getTracks().forEach((t) => t.stop());
  }

  private startLocalVuMeter(stream: MediaStream): void {
    cancelAnimationFrame(this.meterRaf);
    if (this.meterCtx) {
      void this.meterCtx.close().catch(() => {});
      this.meterCtx = null;
    }
    try {
      const ctx = new AudioContext();
      if (ctx.state === 'suspended') {
        void ctx.resume().catch(() => {});
      }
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
    this.sessionGeneration += 1;
    window.clearInterval(this.pingTimer);
    window.clearTimeout(this.iceRestartTimer);
    this.iceRestarting = false;
    this.awaitingAnswer = false;
    cancelAnimationFrame(this.meterRaf);
    if (this.meterCtx) {
      void this.meterCtx.close().catch(() => {});
      this.meterCtx = null;
    }
    this.remoteQueue = [];
    if (this.dc) {
      this.dc.onopen = null;
      this.dc.onclose = null;
      this.dc.onmessage = null;
      try {
        this.dc.close();
      } catch {
        // Ignore
      }
      this.dc = null;
    }
    if (this.ws) {
      this.ws.onopen = null;
      this.ws.onerror = null;
      this.ws.onclose = null;
      this.ws.onmessage = null;
      try {
        this.ws.close();
      } catch {
        // Ignore
      }
      this.ws = null;
    }
    if (this.pc) {
      this.pc.onicecandidate = null;
      this.pc.onconnectionstatechange = null;
      this.pc.ontrack = null;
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
    this.callbacks.onReturnAudioBlocked?.(false);
    this.callbacks.onSignalingState('disconnected');
    this.callbacks.onWebRtcState('offline');
  }
}
