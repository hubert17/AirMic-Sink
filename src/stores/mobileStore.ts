import { defineStore } from 'pinia';
import { computed, ref } from 'vue';
import {
  extractAndScrubPasscodeHash,
  WebRtcMicClient,
} from '@/composables/useWebRtcClient';
import { useMobileKeepAlive } from '@/composables/useMobileKeepAlive';
import type { AudioInputDevice, AudioPreset, ReceiverTelemetrySnapshot } from '@/types/airmic';

export const useMobileStore = defineStore('mobile', () => {
  const passcode = ref('');
  const preset = ref<AudioPreset>('studioVoice');
  const devices = ref<AudioInputDevice[]>([]);
  const selectedDeviceId = ref<string>('');
  const signalingState = ref<'disconnected' | 'connecting' | 'connected'>('disconnected');
  const webrtcState = ref('offline');
  const muted = ref(false);
  const pushToTalk = ref(false);
  const isTestMode = ref(false);
  const localVu = ref(0);
  const returnAudioActive = ref(false);
  const clientRttMs = ref(0);
  const errorMsg = ref<string | null>(null);
  const remoteTelemetry = ref<ReceiverTelemetrySnapshot | null>(null);

  const keepAlive = useMobileKeepAlive();

  const client = new WebRtcMicClient({
    onSignalingState: (s) => {
      signalingState.value = s;
    },
    onWebRtcState: (s) => {
      webrtcState.value = s;
    },
    onError: (msg) => {
      errorMsg.value = msg;
    },
    onLocalVu: (vu) => {
      localVu.value = vu;
    },
    onRemoteTelemetry: (snap) => {
      remoteTelemetry.value = snap;
    },
    onReturnAudioActive: (active) => {
      returnAudioActive.value = active;
    },
    onLatencyProbeResult: (rtt) => {
      clientRttMs.value = rtt;
    },
  });

  const isStreaming = computed(() => signalingState.value !== 'disconnected');
  const selectedDevice = computed(() =>
    devices.value.find((d) => d.deviceId === selectedDeviceId.value),
  );

  async function init() {
    const fromHash = extractAndScrubPasscodeHash();
    if (fromHash) {
      passcode.value = fromHash;
    }
    await loadDevices();
    if (navigator.mediaDevices?.addEventListener) {
      navigator.mediaDevices.addEventListener('devicechange', () => {
        void loadDevices();
      });
    }
  }

  async function loadDevices() {
    try {
      const list = await client.listInputDevices();
      devices.value = list;
      if (!selectedDeviceId.value || !list.some((d) => d.deviceId === selectedDeviceId.value)) {
        selectedDeviceId.value = list[0]?.deviceId ?? '';
      }
    } catch {
      // Mic permission deferred until Start Stream
    }
  }

  async function startStream(testMode = false) {
    errorMsg.value = null;
    if (!passcode.value.trim()) {
      errorMsg.value = 'Enter the Stream Passcode shown on your desktop.';
      return;
    }
    isTestMode.value = testMode;
    muted.value = pushToTalk.value;

    await keepAlive.start();
    try {
      await client.start(
        passcode.value.trim(),
        selectedDeviceId.value || null,
        preset.value,
        testMode,
      );
      if (muted.value) client.setMuted(true);
      await loadDevices();
    } catch (err) {
      errorMsg.value = err instanceof Error ? err.message : String(err);
      client.stop();
      await keepAlive.stop();
    }
  }

  async function stopStream() {
    client.stop();
    await keepAlive.stop();
    isTestMode.value = false;
    muted.value = false;
    remoteTelemetry.value = null;
  }

  function setMuted(next: boolean) {
    muted.value = next;
    client.setMuted(next);
    if ('vibrate' in navigator) {
      navigator.vibrate(next ? 18 : 10);
    }
  }

  async function changeDevice(deviceId: string) {
    selectedDeviceId.value = deviceId;
    if (isStreaming.value) {
      try {
        await client.changeInputDevice(deviceId);
      } catch (err) {
        errorMsg.value = err instanceof Error ? err.message : String(err);
      }
    }
  }

  return {
    passcode,
    preset,
    devices,
    selectedDeviceId,
    selectedDevice,
    signalingState,
    webrtcState,
    muted,
    pushToTalk,
    isTestMode,
    isStreaming,
    localVu,
    returnAudioActive,
    clientRttMs,
    errorMsg,
    remoteTelemetry,
    wakeLockActive: keepAlive.wakeLockActive,
    oledOverlayVisible: keepAlive.oledOverlayVisible,
    isMobileDevice: keepAlive.isMobileDevice,
    dismissOled: keepAlive.dismissOled,
    init,
    loadDevices,
    startStream,
    stopStream,
    setMuted,
    changeDevice,
  };
});
