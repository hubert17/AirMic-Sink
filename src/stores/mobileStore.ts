import { defineStore } from 'pinia';
import { computed, ref } from 'vue';
import {
  extractAndScrubPasscodeHash,
  WebRtcMicClient,
} from '@/composables/useWebRtcClient';
import { useMobileKeepAlive } from '@/composables/useMobileKeepAlive';
import type { AudioInputDevice, AudioPreset, ReceiverTelemetrySnapshot } from '@/types/airmic';
import {
  clearSavedPasscode,
  readSavedPasscode,
  readSavedPreset,
  savePasscode,
  savePreset,
} from '@/utils/mobileStorage';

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
  const returnAudioBlocked = ref(false);
  const clientRttMs = ref(0);
  const errorMsg = ref<string | null>(null);
  const remoteTelemetry = ref<ReceiverTelemetrySnapshot | null>(null);

  const keepAlive = useMobileKeepAlive();
  let isStarting = false;
  let initialized = false;
  const onDeviceChange = () => {
    void loadDevices(false);
  };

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
    onReturnAudioBlocked: (blocked) => {
      returnAudioBlocked.value = blocked;
    },
    onLatencyProbeResult: (rtt) => {
      clientRttMs.value = rtt;
    },
    onUnexpectedClose: () => {
      void stopStream();
    },
  });

  const isStreaming = computed(() => signalingState.value !== 'disconnected');
  const selectedDevice = computed(() =>
    devices.value.find((d) => d.deviceId === selectedDeviceId.value),
  );

  async function init() {
    if (initialized) return;
    initialized = true;
    const savedPreset = readSavedPreset();
    if (savedPreset) {
      preset.value = savedPreset;
    }
    const fromHash = extractAndScrubPasscodeHash();
    if (fromHash) {
      passcode.value = fromHash;
    } else {
      const savedPasscode = readSavedPasscode();
      if (savedPasscode) {
        passcode.value = savedPasscode;
      }
    }
    await loadDevices(false);
    if (navigator.mediaDevices?.addEventListener) {
      navigator.mediaDevices.addEventListener('devicechange', onDeviceChange);
    }
  }

  function dispose() {
    if (!initialized) return;
    initialized = false;
    if (navigator.mediaDevices?.removeEventListener) {
      navigator.mediaDevices.removeEventListener('devicechange', onDeviceChange);
    }
    void stopStream();
  }

  async function loadDevices(requestPermission = false) {
    try {
      const list = await client.listInputDevices(requestPermission);
      devices.value = list;
      if (!selectedDeviceId.value || !list.some((d) => d.deviceId === selectedDeviceId.value)) {
        selectedDeviceId.value = list[0]?.deviceId ?? '';
      }
    } catch {
      // Mic permission deferred until Start Stream
    }
  }

  function setPreset(next: AudioPreset) {
    preset.value = next;
    savePreset(next);
  }

  function clearPasscode() {
    passcode.value = '';
    clearSavedPasscode();
  }

  async function startStream(testMode = false) {
    if (isStarting || isStreaming.value) return;
    errorMsg.value = null;
    const trimmedPasscode = passcode.value.trim();
    if (!trimmedPasscode) {
      errorMsg.value = 'Enter the Stream Passcode shown on your desktop.';
      return;
    }
    isStarting = true;
    isTestMode.value = testMode;
    muted.value = pushToTalk.value;
    client.setMuted(muted.value);

    try {
      await keepAlive.start();
      await client.start(
        trimmedPasscode,
        selectedDeviceId.value || null,
        preset.value,
        testMode,
      );
      savePasscode(trimmedPasscode);
      await loadDevices(false);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      if (message.toLowerCase().includes('invalid passcode')) {
        clearSavedPasscode();
      }
      errorMsg.value = message;
      client.stop();
      await keepAlive.stop();
      isTestMode.value = false;
      muted.value = false;
      clientRttMs.value = 0;
    } finally {
      isStarting = false;
    }
  }

  async function stopStream() {
    client.stop();
    await keepAlive.stop();
    isTestMode.value = false;
    muted.value = false;
    returnAudioBlocked.value = false;
    clientRttMs.value = 0;
    remoteTelemetry.value = null;
  }

  async function resumeReturnAudio() {
    await client.resumeReturnAudio();
  }

  function setMuted(next: boolean) {
    if (muted.value === next) return;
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
    returnAudioBlocked,
    clientRttMs,
    errorMsg,
    remoteTelemetry,
    wakeLockActive: keepAlive.wakeLockActive,
    oledOverlayVisible: keepAlive.oledOverlayVisible,
    isMobileDevice: keepAlive.isMobileDevice,
    dismissOled: keepAlive.dismissOled,
    init,
    dispose,
    loadDevices,
    setPreset,
    clearPasscode,
    startStream,
    stopStream,
    resumeReturnAudio,
    setMuted,
    changeDevice,
  };
});
