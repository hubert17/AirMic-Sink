import { defineStore } from 'pinia';
import { computed, ref } from 'vue';
import { isTauriRuntime, tauriInvoke, tauriListen } from '@/composables/usePlatform';
import type {
  AppStateSnapshot,
  DspSettings,
  ReceiverTelemetrySnapshot,
  TelemetryEventPayload,
  TunnelMode,
  TunnelProtocol,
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
  const hasUpstream = ref(false);
  const logs = ref<UiLogEntry[]>([]);
  const errorMsg = ref<string | null>(null);
  const busyAction = ref(false);
  const checkingCloudflaredUpdate = ref(false);
  const pairingModalOpen = ref(false);
  const logsDrawerExpanded = ref(false);

  const uaPlatform =
    typeof navigator !== 'undefined' && /windows/i.test(navigator.userAgent)
      ? 'windows'
      : typeof navigator !== 'undefined' && /macintosh|mac os x/i.test(navigator.userAgent)
        ? 'macos'
        : 'unknown';
  const isMac = computed(() => (state.value?.driverStatus.platform ?? uaPlatform) === 'macos');
  const isWindows = computed(
    () => (state.value?.driverStatus.platform ?? uaPlatform) === 'windows',
  );

  let unlistenFns: Array<() => void> = [];
  let logPollTimer = 0;
  let initialized = false;
  let disposed = false;

  async function registerListener<T>(event: string, handler: (payload: T) => void) {
    const unlisten = await tauriListen<T>(event, handler);
    if (disposed) {
      unlisten();
    } else {
      unlistenFns.push(unlisten);
    }
  }

  async function init() {
    if (initialized) return;
    initialized = true;
    disposed = false;

    await refreshState();
    await refreshLogs();
    if (disposed) return;

    await Promise.all([
      registerListener<TelemetryEventPayload>('airmic://telemetry', (payload) => {
        telemetry.value = payload.telemetry;
        hasUpstream.value = Boolean(payload.hasUpstream);
        if (state.value) {
          state.value.sessionStatus = payload.sessionStatus;
          state.value.serverRunning = payload.serverRunning;
          state.value.muted = payload.muted;
        }
      }),
      registerListener('airmic://state-dirty', () => {
        void refreshState();
      }),
      registerListener('airmic://devices-changed', () => {
        void refreshState();
      }),
      registerListener<boolean>('airmic://mute-changed', (muted) => {
        if (state.value) state.value.muted = muted;
      }),
      registerListener('airmic://copy-magic-link', () => {
        if (state.value?.magicLink) {
          void copyToClipboard(state.value.magicLink);
        }
      }),
    ]);

    if (disposed) return;
    logPollTimer = window.setInterval(() => {
      if (!document.hidden && logsDrawerExpanded.value) {
        void refreshLogs();
      }
    }, 1000);
  }

  function dispose() {
    disposed = true;
    initialized = false;
    unlistenFns.forEach((u) => u());
    unlistenFns = [];
    clearInterval(logPollTimer);
    logPollTimer = 0;
  }

  async function refreshState() {
    try {
      state.value = await tauriInvoke<AppStateSnapshot>('get_app_state');
    } catch (e) {
      errorMsg.value = String(e);
    }
  }

  async function refreshLogs() {
    try {
      logs.value = await tauriInvoke<UiLogEntry[]>('get_logs');
    } catch {
      // Ignore transient log read errors
    }
  }

  async function clearLogs() {
    try {
      await tauriInvoke('clear_logs');
      logs.value = [];
    } catch (e) {
      errorMsg.value = String(e);
    }
  }

  async function openLogsFolder() {
    errorMsg.value = null;
    try {
      await tauriInvoke('open_logs_folder');
    } catch (e) {
      errorMsg.value = String(e);
    }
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
  ): Promise<boolean> {
    errorMsg.value = null;
    try {
      state.value = await tauriInvoke<AppStateSnapshot>('update_server_settings', {
        port,
        bindAllInterfaces,
        publicTunnelUrl,
        autoStartServer,
      });
      return true;
    } catch (e) {
      errorMsg.value = String(e);
      return false;
    }
  }

  async function updateTunnelSettings(
    mode: TunnelMode,
    protocol: TunnelProtocol,
    autoStartTunnel: boolean,
    tunnelToken?: string,
    clearTunnelToken?: boolean,
  ): Promise<boolean> {
    errorMsg.value = null;
    try {
      state.value = await tauriInvoke<AppStateSnapshot>('update_tunnel_settings', {
        mode,
        protocol,
        autoStartTunnel,
        tunnelToken: tunnelToken ?? null,
        clearTunnelToken: clearTunnelToken ?? false,
      });
      return true;
    } catch (e) {
      errorMsg.value = String(e);
      return false;
    }
  }

  async function startTunnel(): Promise<boolean> {
    errorMsg.value = null;
    busyAction.value = true;
    try {
      state.value = await tauriInvoke<AppStateSnapshot>('start_tunnel');
      return true;
    } catch (e) {
      errorMsg.value = String(e);
      return false;
    } finally {
      busyAction.value = false;
    }
  }

  async function stopTunnel(): Promise<void> {
    errorMsg.value = null;
    busyAction.value = true;
    try {
      state.value = await tauriInvoke<AppStateSnapshot>('stop_tunnel');
    } catch (e) {
      errorMsg.value = String(e);
    } finally {
      busyAction.value = false;
    }
  }

  async function installOrUpdateCloudflared(): Promise<boolean> {
    errorMsg.value = null;
    busyAction.value = true;
    try {
      state.value = await tauriInvoke<AppStateSnapshot>('install_or_update_cloudflared');
      return true;
    } catch (e) {
      errorMsg.value = String(e);
      return false;
    } finally {
      busyAction.value = false;
    }
  }

  async function checkCloudflaredUpdate(force = false): Promise<void> {
    if (checkingCloudflaredUpdate.value) return;
    checkingCloudflaredUpdate.value = true;
    try {
      state.value = await tauriInvoke<AppStateSnapshot>('check_cloudflared_update', { force });
    } catch {
      // Silently ignore offline or rate-limited release checks
    } finally {
      checkingCloudflaredUpdate.value = false;
    }
  }

  async function regeneratePasscode() {
    errorMsg.value = null;
    try {
      state.value = await tauriInvoke<AppStateSnapshot>('regenerate_passcode');
    } catch (e) {
      errorMsg.value = String(e);
    }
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
    errorMsg.value = null;
    try {
      state.value = await tauriInvoke<AppStateSnapshot>('rescan_virtual_devices');
    } catch (e) {
      errorMsg.value = String(e);
    }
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

  async function requestMicPermission() {
    errorMsg.value = null;
    try {
      state.value = await tauriInvoke<AppStateSnapshot>('request_mic_permission');
    } catch (e) {
      errorMsg.value = String(e);
    }
  }

  async function openMicPrivacySettings() {
    errorMsg.value = null;
    try {
      await tauriInvoke('open_mic_privacy_settings');
    } catch (e) {
      errorMsg.value = String(e);
    }
  }

  async function installVirtualDriver() {
    errorMsg.value = null;
    busyAction.value = true;
    try {
      state.value = await tauriInvoke<AppStateSnapshot>('install_virtual_driver');
    } catch (e) {
      errorMsg.value = String(e);
    } finally {
      busyAction.value = false;
    }
  }

  async function openDriverDownload() {
    errorMsg.value = null;
    try {
      await tauriInvoke('open_driver_download');
    } catch (e) {
      errorMsg.value = String(e);
    }
  }

  async function openCloudflareTurnDashboard() {
    errorMsg.value = null;
    if (!isTauriRuntime()) {
      window.open(
        'https://dash.cloudflare.com/?to=/:account/realtime/turn/overview',
        '_blank',
        'noopener,noreferrer',
      );
      return;
    }
    try {
      await tauriInvoke('open_cloudflare_turn_dashboard');
    } catch (e) {
      errorMsg.value = String(e);
    }
  }

  async function installBlackhole() {
    return installVirtualDriver();
  }

  async function openBlackholeDownload() {
    return openDriverDownload();
  }

  async function setMute(muted: boolean) {
    errorMsg.value = null;
    try {
      const next = await tauriInvoke<boolean>('set_mute', { muted });
      if (state.value) state.value.muted = next;
    } catch (e) {
      errorMsg.value = String(e);
    }
  }

  async function setOutputGain(gainPct: number, persist = true) {
    if (state.value) state.value.config.outputGainPct = gainPct;
    try {
      const next = await tauriInvoke<number>('set_output_gain', { gainPct, persist });
      if (state.value && persist) state.value.config.outputGainPct = next;
    } catch (e) {
      errorMsg.value = String(e);
    }
  }

  async function setDspSettings(dsp: DspSettings) {
    errorMsg.value = null;
    try {
      const next = await tauriInvoke<DspSettings>('set_dsp_settings', { dsp });
      if (state.value) state.value.config.dsp = next;
    } catch (e) {
      errorMsg.value = String(e);
    }
  }

  async function setTurnSettings(turn: TurnConfig, turnSecret?: string): Promise<boolean> {
    errorMsg.value = null;
    try {
      state.value = await tauriInvoke<AppStateSnapshot>('set_turn_settings', {
        turn,
        turnSecret: turnSecret ?? null,
      });
      return true;
    } catch (e) {
      errorMsg.value = String(e);
      return false;
    }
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
    hasUpstream,
    logs,
    errorMsg,
    busyAction,
    checkingCloudflaredUpdate,
    pairingModalOpen,
    logsDrawerExpanded,
    isMac,
    isWindows,
    init,
    dispose,
    refreshState,
    refreshLogs,
    clearLogs,
    openLogsFolder,
    toggleServer,
    updateServerSettings,
    updateTunnelSettings,
    startTunnel,
    stopTunnel,
    installOrUpdateCloudflared,
    checkCloudflaredUpdate,
    regeneratePasscode,
    setCustomPasscode,
    rescanDevices,
    setRouting,
    requestMicPermission,
    openMicPrivacySettings,
    installVirtualDriver,
    openDriverDownload,
    openCloudflareTurnDashboard,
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
