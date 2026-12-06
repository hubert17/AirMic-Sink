export type AudioPreset = 'studioVoice' | 'ultraLowLan' | 'travelResilient' | 'musicHiFi';

export interface DspSettings {
  hpfEnabled: boolean;
  rnnoiseEnabled: boolean;
  limiterEnabled: boolean;
}

export type TurnProvider =
  | { provider: 'cloudflareRealtime'; keyId: string }
  | { provider: 'custom'; urls: string[]; username: string };

export interface TurnConfig {
  enabled: boolean;
  provider?: TurnProvider | null;
}

export interface VirtualAudioDevice {
  id: number;
  uid: string;
  name: string;
  manufacturer: string;
  inputChannels: number;
  outputChannels: number;
  sampleRate: number;
  priority: number;
  isDefaultOutput?: boolean;
}

export interface DriverSetupStatus {
  platform: 'macos' | 'windows' | string;
  hasVirtualDriver: boolean;
  homebrewAvailable: boolean;
  autoInstallAvailable: boolean;
  recommendedDriverName: string;
  installButtonLabel: string;
  downloadButtonLabel: string;
  detectedNames: string[];
}

export interface PersistedConfig {
  serverPort: number;
  bindAllInterfaces: boolean;
  publicTunnelUrl: string;
  autoStartServer: boolean;
  hasSavedRouting: boolean;
  outputSinkUid: string | null;
  inputCaptureUid: string | null;
  outputGainPct: number;
  dsp: DspSettings;
  turn: TurnConfig;
  globalMuteShortcut: string;
}

export interface AppStateSnapshot {
  serverRunning: boolean;
  serverAddr: string;
  serverError: string | null;
  sessionStatus: string;
  activePreset: string | null;
  muted: boolean;
  testToneActive: boolean;
  config: PersistedConfig;
  streamPasscode: string;
  hasTurnSecret: boolean;
  magicLink: string;
  orbstackOrigin: string;
  virtualDevices: VirtualAudioDevice[];
  driverStatus: DriverSetupStatus;
}

export interface ReceiverTelemetrySnapshot {
  rttMs: number;
  jitterMs: number;
  packetLossPct: number;
  bufferFillMs: number;
  targetBufferMs: number;
  fecRecovered: number;
  plcFrames: number;
  underruns: number;
  incomingVu: number;
  outgoingVu: number;
  rnnoiseActive: boolean;
  activeFrameMs: number;
  iceCandidateType: string;
  measuredAcousticRttMs: number | null;
}

export interface TelemetryEventPayload {
  sessionStatus: string;
  serverRunning: boolean;
  muted: boolean;
  hasUpstream?: boolean;
  telemetry: ReceiverTelemetrySnapshot;
}

export interface UiLogEntry {
  timestamp: string;
  level: string;
  message: string;
}

export interface IceServerEntry {
  urls: string[];
  username?: string;
  credential?: string;
}

export interface AudioInputDevice {
  deviceId: string;
  label: string;
  isBluetoothSuspect: boolean;
}
