import { defineStore } from 'pinia';
import { ref } from 'vue';
import { isTauriRuntime, tauriInvoke, tauriListen } from '@/composables/usePlatform';
import type {
  AppStateSnapshot,
  DspSettings,
  ReceiverTelemetrySnapshot,
  TelemetryEventPayload,
  TurnConfig,
  UiLogEntry,
} from '@/types/airmic';

const EMPTY_TELEMETRY: ReceiverTelemetrySnapshot = {
  rttMs: 0,
  jitterMs: 0,
  packetLossPct: 0,
  bufferFillMs: 0,
  targetBufferMs: 30,
  fecRecovered: 0,
  plcFrames: 0,
  underruns: 0,
  incomingVu: 0,
  outgoingVu: 0,
  rnnoiseActive: false,
  activeFrameMs: 20,
  iceCandidateType: 'unknown',
  measuredAcousticRttMs: null,
};

export const useDesktopStore = defineStore('desktop', () => {
  const state = ref<AppStateSnapshot | null>(null);
  const telemetry = ref<ReceiverTelemetrySnapshot>({ ...EMPTY_TELEMETRY });
  const logs = ref<UiLogEntry[]>([]);
  const errorMsg = ref<string | null>(null);
  const busyAction = ref(false);
  const pairingModalOpen = ref(false);

  let unlistenFns: Array<() => void> = [];
  let logPollTimer = 0;

  async function init() {
    await refreshState();
    await refreshLogs();

    unlistenFns.push(
      await tauriListen<TelemetryEventPayload>('airmic://telemetry', (payload) => {
        telemetry.value = payload.telemetry;
        if (state.value) {
          state.value.sessionStatus = payload.sessionStatus;
          state.value.serverRunning = payload.serverRunning;
          state.value.muted = payload.muted;
        }
      }),
    );

    unlistenFns.push(
      await tauriListen('airmic://state-dirty', () => {
        void refreshState();
      }),
    );

    unlistenFns.push(
      await tauriListen('airmic://devices-changed', () => {
        void rescanDevices();
      }),
    );

    unlistenFns.push(
      await tauriListen<boolean>('airmic://mute-changed', (muted) => {
        if (state.value) state.value.muted = muted;
      }),
    );

    unlistenFns.push(
      await tauriListen('airmic://copy-magic-link', () => {
        if (state.value?.magicLink) {
          void copyToClipboard(state.value.magicLink);
        }
      }),
    );

    logPollTimer = window.setInterval(() => {
      void refreshLogs();
    }, 1000);
  }

  function dispose() {
    unlistenFns.forEach((u) => u());
    unlistenFns = [];
    clearInterval(logPollTimer);
  }

  async function refreshState() {
    state.value = await tauriInvoke<AppStateSnapshot>('get_app_state');
  }

  async function refreshLogs() {
    logs.value = await tauriInvoke<UiLogEntry[]>('get_logs');
  }

  async function clearLogs() {
    await tauriInvoke('clear_logs');
    logs.value = [];
  }

  async function openLogsFolder() {
    await tauriInvoke('open_logs_folder');
  }

  async function toggleServer() {
    if (!state.value) return;
    errorMsg.value = null;
    busyAction.value = true;
    try {
      state.value = await tauriInvoke<AppStateSnapshot>(
        state.value.serverRunning ? 'stop_server' : 'start_server',
      );
    } catch (e) {
      errorMsg.value = String(e);
    } finally {
      busyAction.value = false;
    }
  }

  async function updateServerSettings(
    port: number,
    bindAllInterfaces: boolean,
    publicTunnelUrl: string,
    autoStartServer: boolean,
  ) {
    errorMsg.value = null;
    state.value = await tauriInvoke<AppStateSnapshot>('update_server_settings', {
      port,
      bindAllInterfaces,
      publicTunnelUrl,
      autoStartServer,
    });
  }

  async function regeneratePasscode() {
    state.value = await tauriInvoke<AppStateSnapshot>('regenerate_passcode');
  }

  async function setCustomPasscode(passcode: string) {
    errorMsg.value = null;
    try {
      state.value = await tauriInvoke<AppStateSnapshot>('set_custom_passcode', { passcode });
    } catch (e) {
      errorMsg.value = String(e);
    }
  }

  async function rescanDevices() {
    state.value = await tauriInvoke<AppStateSnapshot>('rescan_virtual_devices');
  }

  async function setRouting(outputSinkUid: string | null, inputCaptureUid: string | null) {
    errorMsg.value = null;
    try {
      state.value = await tauriInvoke<AppStateSnapshot>('set_audio_routing', {
        outputSinkUid,
        inputCaptureUid,
      });
    } catch (e) {
      errorMsg.value = String(e);
    }
  }

  async function installBlackhole() {
    errorMsg.value = null;
    busyAction.value = true;
    try {
      state.value = await tauriInvoke<AppStateSnapshot>('install_blackhole');
    } catch (e) {
      errorMsg.value = String(e);
    } finally {
      busyAction.value = false;
    }
  }

  async function openBlackholeDownload() {
    await tauriInvoke('open_blackhole_download');
  }

  async function setMute(muted: boolean) {
    const next = await tauriInvoke<boolean>('set_mute', { muted });
    if (state.value) state.value.muted = next;
  }

  async function setOutputGain(gainPct: number) {
    const next = await tauriInvoke<number>('set_output_gain', { gainPct });
    if (state.value) state.value.config.outputGainPct = next;
  }

  async function setDspSettings(dsp: DspSettings) {
    const next = await tauriInvoke<DspSettings>('set_dsp_settings', { dsp });
    if (state.value) state.value.config.dsp = next;
  }

  async function setTurnSettings(turn: TurnConfig, turnSecret?: string) {
    errorMsg.value = null;
    state.value = await tauriInvoke<AppStateSnapshot>('set_turn_settings', {
      turn,
      turnSecret: turnSecret ?? null,
    });
  }

  async function toggle440HzTest() {
    errorMsg.value = null;
    try {
      state.value = await tauriInvoke<AppStateSnapshot>('toggle_440hz_test');
    } catch (e) {
      errorMsg.value = String(e);
    }
  }

  async function runLatencyProbe() {
    errorMsg.value = null;
    try {
      await tauriInvoke('run_latency_probe');
    } catch (e) {
      errorMsg.value = String(e);
    }
  }

  async function startWindowDrag() {
    await tauriInvoke('start_window_drag');
  }

  async function toggleMaximizeHeight() {
    await tauriInvoke('toggle_maximize_height');
  }

  async function copyToClipboard(text: string): Promise<boolean> {
    if (!text) return false;
    if (isTauriRuntime()) {
      try {
        await tauriInvoke('copy_to_clipboard', { text });
        return true;
      } catch {
        // Fallback to browser clipboard API if native command fails
      }
    }
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      return false;
    }
  }

  return {
    state,
    telemetry,
    logs,
    errorMsg,
    busyAction,
    pairingModalOpen,
    init,
    dispose,
    refreshState,
    clearLogs,
    openLogsFolder,
    toggleServer,
    updateServerSettings,
    regeneratePasscode,
    setCustomPasscode,
    rescanDevices,
    setRouting,
    installBlackhole,
    openBlackholeDownload,
    setMute,
    setOutputGain,
    setDspSettings,
    setTurnSettings,
    toggle440HzTest,
    runLatencyProbe,
    startWindowDrag,
    toggleMaximizeHeight,
    copyToClipboard,
  };
});
