<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue';
import { encode } from 'uqr';
import {
  AlertTriangle,
  Check,
  Copy,
  Download,
  Eye,
  EyeOff,
  Loader2,
  Play,
  RefreshCw,
  Square,
  X,
} from '@lucide/vue';
import { useDesktopStore } from '@/stores/desktopStore';
import type { TunnelMode, TunnelProtocol } from '@/types/airmic';
import { extractCloudflareTunnelToken } from '@/utils/tunnelToken';

const store = useDesktopStore();
const dialogRef = ref<HTMLDialogElement | null>(null);

const tunnelMode = ref<TunnelMode>('managedToken');
const tunnelProtocol = ref<TunnelProtocol>('auto');
const autoStartTunnel = ref(true);
const tokenInput = ref('');
const clearSavedToken = ref(false);
const showToken = ref(false);
const tokenExtractedNotice = ref(false);
let tokenExtractedTimer = 0;

const port = ref(8443);
const bindAll = ref(false);
const tunnelUrl = ref('');
const autoStart = ref(true);

const copiedField = ref<string | null>(null);
const savedNotice = ref(false);
const localError = ref<string | null>(null);
let backdropDownOutside = false;

watch(
  () => store.pairingModalOpen,
  (open) => {
    const dlg = dialogRef.value;
    if (!dlg) return;
    if (open) {
      localError.value = null;
      tokenInput.value = '';
      clearSavedToken.value = false;
      showToken.value = false;
      tokenExtractedNotice.value = false;
      if (store.state) {
        port.value = store.state.config.serverPort;
        bindAll.value = store.state.config.bindAllInterfaces;
        tunnelUrl.value = store.state.config.publicTunnelUrl;
        autoStart.value = store.state.config.autoStartServer;
        tunnelMode.value = store.state.config.tunnelMode ?? 'external';
        tunnelProtocol.value = store.state.config.tunnelProtocol ?? 'auto';
        autoStartTunnel.value = store.state.config.autoStartTunnel ?? true;
      }
      if (!dlg.open) dlg.showModal();
      if (tunnelMode.value !== 'external') {
        void store.checkCloudflaredUpdate();
      }
    } else if (dlg.open) {
      dlg.close();
    }
  },
);

watch(tunnelMode, (mode) => {
  if (store.pairingModalOpen && mode !== 'external') {
    void store.checkCloudflaredUpdate();
  }
});

const windowsServiceOrigin = computed(() => {
  const activePort = store.state?.config.serverPort ?? port.value;
  if (bindAll.value || store.state?.config.bindAllInterfaces) {
    return `http://host.docker.internal:${activePort}`;
  }
  return `http://127.0.0.1:${activePort}`;
});

const displayedOrigin = computed(() =>
  store.isWindows
    ? windowsServiceOrigin.value
    : (store.state?.orbstackOrigin ?? 'http://host.docker.internal:8443'),
);

const tunnelSnap = computed(() => store.state?.tunnel);

const isTunnelRunningOrBusy = computed(() => {
  const s = tunnelSnap.value?.status;
  return s === 'downloading' || s === 'starting' || s === 'connected';
});

const tunnelBadge = computed(() => {
  const t = tunnelSnap.value;
  if (!t) {
    return {
      label: 'Stopped',
      cls: 'border-zinc-700/80 bg-zinc-800/70 text-zinc-400',
      dot: 'bg-zinc-500',
    };
  }
  switch (t.status) {
    case 'connected': {
      const parts = ['Connected'];
      if (t.readyConnections > 0) parts.push(`${t.readyConnections} conns`);
      if (t.activeProtocol) parts.push(t.activeProtocol);
      return {
        label: parts.join(' · '),
        cls: 'border-emerald-500/30 bg-emerald-500/10 text-emerald-300',
        dot: 'bg-emerald-400',
      };
    }
    case 'downloading':
      return {
        label:
          t.downloadProgressPct !== null
            ? `Downloading ${t.downloadProgressPct}%...`
            : 'Downloading cloudflared...',
        cls: 'border-amber-500/30 bg-amber-500/10 text-amber-300',
        dot: 'animate-pulse bg-amber-400',
      };
    case 'starting':
      return {
        label: 'Connecting...',
        cls: 'border-amber-500/30 bg-amber-500/10 text-amber-300',
        dot: 'animate-pulse bg-amber-400',
      };
    case 'error':
      return {
        label: 'Error',
        cls: 'border-rose-500/30 bg-rose-500/10 text-rose-300',
        dot: 'bg-rose-400',
      };
    case 'disabled':
    case 'stopped':
    default:
      return {
        label: 'Stopped',
        cls: 'border-zinc-700/80 bg-zinc-800/70 text-zinc-400',
        dot: 'bg-zinc-500',
      };
  }
});

const binaryLabel = computed(() => {
  const bin = tunnelSnap.value?.binary;
  if (!bin?.installed) {
    return bin?.latestVersion
      ? `Not installed (latest v${bin.latestVersion}) — auto-downloads on start`
      : 'Not installed — auto-downloads on start';
  }
  const ver = bin.version ? `v${bin.version}` : 'installed';
  const src = bin.source === 'system' ? 'system PATH' : 'managed';
  return `${ver} · ${src}`;
});

const magicHostDisplay = computed(() => {
  const link = store.state?.magicLink ?? '';
  if (!link) return null;
  try {
    const parsed = new URL(link);
    return {
      origin: parsed.origin,
      isLocalOnly: parsed.hostname === '127.0.0.1' || parsed.hostname === 'localhost',
    };
  } catch {
    return null;
  }
});

const displayedModalError = computed(() => {
  if (localError.value) return localError.value;
  if (tunnelMode.value !== 'external' && tunnelSnap.value?.lastError) {
    return tunnelSnap.value.lastError;
  }
  return null;
});

const qrData = computed(() => {
  const link = store.state?.magicLink;
  if (!link) return null;
  const res = encode(link, { border: 2, ecc: 'M' });
  let d = '';
  for (let y = 0; y < res.size; y++) {
    const row = res.data[y];
    for (let x = 0; x < res.size; x++) {
      if (row[x]) d += `M${x},${y}h1v1h-1z`;
    }
  }
  return { viewBox: `0 0 ${res.size} ${res.size}`, path: d };
});

async function copyText(text: string, field: string) {
  if (!text) return;
  const ok = await store.copyToClipboard(text);
  if (!ok) return;
  copiedField.value = field;
  window.setTimeout(() => {
    if (copiedField.value === field) copiedField.value = null;
  }, 1500);
}

function validatePort(): number | null {
  const p = Number(port.value);
  if (!Number.isInteger(p) || p < 1024 || p > 65535) {
    localError.value = 'Port must be an integer between 1024 and 65535.';
    return null;
  }
  return p;
}

async function applySettings(): Promise<boolean> {
  localError.value = null;
  const validPort = validatePort();
  if (validPort === null) return false;

  const okServer = await store.updateServerSettings(
    validPort,
    bindAll.value,
    tunnelUrl.value,
    autoStart.value,
  );
  if (!okServer) {
    localError.value = store.errorMsg ?? 'Failed saving server settings.';
    return false;
  }

  const okTunnel = await store.updateTunnelSettings(
    tunnelMode.value,
    tunnelProtocol.value,
    autoStartTunnel.value,
    tokenInput.value.trim() ? tokenInput.value : undefined,
    clearSavedToken.value,
  );
  if (!okTunnel) {
    localError.value = store.errorMsg ?? 'Failed saving tunnel settings.';
    return false;
  }

  tokenInput.value = '';
  clearSavedToken.value = false;
  return true;
}

async function saveAll() {
  const ok = await applySettings();
  if (ok) {
    savedNotice.value = true;
    window.setTimeout(() => {
      savedNotice.value = false;
    }, 1800);
  }
}

async function toggleTunnel() {
  localError.value = null;
  if (isTunnelRunningOrBusy.value) {
    await store.stopTunnel();
    return;
  }
  const saved = await applySettings();
  if (!saved) return;
  const started = await store.startTunnel();
  if (!started) {
    localError.value = store.errorMsg ?? 'Failed starting Cloudflare tunnel.';
  }
}

async function handleInstallOrUpdate() {
  localError.value = null;
  const ok = await store.installOrUpdateCloudflared();
  if (!ok) {
    localError.value = store.errorMsg ?? 'Failed downloading cloudflared.';
  }
}

function markTokenExtracted() {
  tokenExtractedNotice.value = true;
  clearTimeout(tokenExtractedTimer);
  tokenExtractedTimer = window.setTimeout(() => {
    tokenExtractedNotice.value = false;
  }, 4000);
}

function handleTokenPaste(e: ClipboardEvent) {
  const raw = e.clipboardData?.getData('text');
  if (!raw) return;
  const res = extractCloudflareTunnelToken(raw);
  if (res) {
    e.preventDefault();
    tokenInput.value = res.token;
    clearSavedToken.value = false;
    if (res.extractedFromCommand) {
      markTokenExtracted();
    } else {
      tokenExtractedNotice.value = false;
    }
  }
}

function handleTokenInput() {
  clearSavedToken.value = false;
  if (/\s/.test(tokenInput.value)) {
    const res = extractCloudflareTunnelToken(tokenInput.value);
    if (res && res.extractedFromCommand) {
      tokenInput.value = res.token;
      markTokenExtracted();
      return;
    }
  }
  tokenExtractedNotice.value = false;
}

function clearTokenField() {
  tokenInput.value = '';
  clearSavedToken.value = true;
  tokenExtractedNotice.value = false;
}

function useDetectedUrl(url: string) {
  tunnelUrl.value = url;
}

function isOutsideDialog(e: PointerEvent): boolean {
  const dlg = dialogRef.value;
  if (!dlg) return false;
  const r = dlg.getBoundingClientRect();
  return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
}

function handleBackdropPointerDown(e: PointerEvent) {
  backdropDownOutside = isOutsideDialog(e);
}

function handleBackdropPointerUp(e: PointerEvent) {
  if (backdropDownOutside && isOutsideDialog(e)) {
    store.pairingModalOpen = false;
  }
  backdropDownOutside = false;
}

onBeforeUnmount(() => {
  clearTimeout(tokenExtractedTimer);
});
</script>

<template>
  <dialog
    ref="dialogRef"
    aria-labelledby="pairing-dialog-title"
    class="m-auto max-h-[88vh] w-full max-w-3xl overflow-y-auto rounded-2xl border border-white/10 bg-zinc-900 p-0 text-zinc-100 shadow-2xl"
    @close="store.pairingModalOpen = false"
    @pointerdown="handleBackdropPointerDown"
    @pointerup="handleBackdropPointerUp"
  >
    <div
      class="sticky top-0 z-10 flex items-center justify-between border-b border-white/8 bg-zinc-900/95 px-6 py-4 backdrop-blur-md"
    >
      <div>
        <h1 id="pairing-dialog-title" class="text-base font-semibold text-zinc-100">
          Cloudflare Tunnel &amp; Mobile Pairing
        </h1>
        <p class="text-xs text-zinc-400">
          Use an external tunnel (OrbStack / Docker) or launch the managed
          <code class="text-violet-300">cloudflared</code> sidecar right inside AirMic.
        </p>
      </div>
      <button
        type="button"
        aria-label="Close pairing dialog"
        class="rounded-lg p-1.5 text-zinc-400 transition hover:bg-zinc-800 hover:text-zinc-100"
        @click="store.pairingModalOpen = false"
      >
        <X class="h-4 w-4" />
      </button>
    </div>

    <div class="grid gap-5 p-6 md:grid-cols-[1fr_220px]">
      <div class="space-y-4">
        <!-- 3-Mode Tunnel Selector -->
        <div class="grid grid-cols-3 gap-1.5 rounded-xl border border-white/8 bg-zinc-950/80 p-1">
          <button
            type="button"
            class="rounded-lg px-2.5 py-2 text-xs font-medium transition"
            :class="
              tunnelMode === 'managedToken'
                ? 'bg-violet-600 text-white shadow-sm'
                : 'text-zinc-400 hover:text-zinc-200'
            "
            @click="tunnelMode = 'managedToken'"
          >
            Built-in Token
          </button>
          <button
            type="button"
            class="rounded-lg px-2.5 py-2 text-xs font-medium transition"
            :class="
              tunnelMode === 'quickTunnel'
                ? 'bg-violet-600 text-white shadow-sm'
                : 'text-zinc-400 hover:text-zinc-200'
            "
            @click="tunnelMode = 'quickTunnel'"
          >
            Quick Tunnel
          </button>
          <button
            type="button"
            class="rounded-lg px-2.5 py-2 text-xs font-medium transition"
            :class="
              tunnelMode === 'external'
                ? 'bg-violet-600 text-white shadow-sm'
                : 'text-zinc-400 hover:text-zinc-200'
            "
            @click="tunnelMode = 'external'"
          >
            External
          </button>
        </div>

        <!-- Mode 1: External (OrbStack / Docker / Native CLI) -->
        <template v-if="tunnelMode === 'external'">
          <div class="rounded-xl border border-white/8 bg-zinc-950/70 p-3">
            <div class="text-[11px] font-medium uppercase tracking-wider text-zinc-400">
              {{
                store.isWindows
                  ? bindAll
                    ? 'Docker cloudflared Service Origin'
                    : 'Native cloudflared Service Origin'
                  : 'OrbStack cloudflared Service Origin'
              }}
            </div>
            <div class="mt-1.5 flex items-center justify-between gap-2">
              <code class="font-mono text-xs text-sky-300">
                {{ displayedOrigin }}
              </code>
              <button
                type="button"
                class="inline-flex items-center gap-1 rounded-lg border border-white/10 bg-zinc-800 px-2.5 py-1 text-[11px] text-zinc-200 hover:bg-zinc-700"
                @click="copyText(displayedOrigin, 'origin')"
              >
                <component :is="copiedField === 'origin' ? Check : Copy" class="h-3 w-3" />
                <span>{{ copiedField === 'origin' ? 'Copied' : 'Copy' }}</span>
              </button>
            </div>
          </div>

          <label class="block">
            <span class="text-xs font-medium text-zinc-300">Public Cloudflare Tunnel URL</span>
            <input
              v-model="tunnelUrl"
              type="url"
              placeholder="https://airmic.yourdomain.com"
              class="mt-1 w-full rounded-xl border border-white/10 bg-zinc-950 px-3 py-2 text-sm text-zinc-100 placeholder:text-zinc-600 outline-none focus:border-violet-500"
            />
          </label>
        </template>

        <!-- Mode 2 & 3: Managed Sidecar (Token or Quick Tunnel) -->
        <template v-else>
          <!-- Live Status & Start/Stop Control -->
          <div
            class="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-white/8 bg-zinc-950/70 px-3.5 py-2.5"
          >
            <div
              class="inline-flex items-center gap-2 rounded-full border px-2.5 py-1 text-xs font-medium"
              :class="tunnelBadge.cls"
            >
              <span class="h-2 w-2 rounded-full" :class="tunnelBadge.dot" />
              <span>{{ tunnelBadge.label }}</span>
            </div>

            <button
              type="button"
              :disabled="store.busyAction"
              class="inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-semibold transition disabled:cursor-not-allowed disabled:opacity-50"
              :class="
                isTunnelRunningOrBusy
                  ? 'border border-rose-500/30 bg-rose-500/15 text-rose-200 hover:bg-rose-500/25'
                  : 'bg-emerald-600 text-white hover:bg-emerald-500'
              "
              @click="toggleTunnel"
            >
              <Loader2
                v-if="tunnelSnap?.status === 'downloading'"
                class="h-3.5 w-3.5 animate-spin"
              />
              <Square v-else-if="isTunnelRunningOrBusy" class="h-3.5 w-3.5" />
              <Play v-else class="h-3.5 w-3.5" />
              <span>
                {{
                  isTunnelRunningOrBusy
                    ? tunnelSnap?.mode !== tunnelMode
                      ? 'Stop Active Tunnel'
                      : 'Stop Tunnel'
                    : tunnelMode === 'quickTunnel'
                      ? 'Start Quick Tunnel'
                      : 'Start Tunnel'
                }}
              </span>
            </button>
          </div>

          <!-- Built-in Token Fields -->
          <template v-if="tunnelMode === 'managedToken'">
            <div>
              <div class="flex flex-wrap items-center justify-between gap-2">
                <span class="text-xs font-medium text-zinc-300">
                  Cloudflare Tunnel Token
                  <span
                    v-if="store.state?.hasTunnelToken && !clearSavedToken"
                    class="ml-1 text-emerald-400"
                  >
                    (saved)
                  </span>
                  <span
                    v-if="tokenExtractedNotice"
                    class="ml-1.5 rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10px] font-medium text-emerald-300"
                  >
                    Token extracted
                  </span>
                </span>
                <button
                  v-if="store.state?.hasTunnelToken && !clearSavedToken"
                  type="button"
                  class="text-[11px] text-zinc-400 hover:text-rose-300"
                  @click="clearTokenField"
                >
                  Clear saved token
                </button>
              </div>
              <div class="relative mt-1">
                <input
                  v-model="tokenInput"
                  :type="showToken ? 'text' : 'password'"
                  autocomplete="off"
                  spellcheck="false"
                  :placeholder="
                    store.state?.hasTunnelToken && !clearSavedToken
                      ? '•••••••• (saved — paste command or new token to replace)'
                      : 'Paste any cloudflared command or tunnel token'
                  "
                  class="w-full rounded-xl border border-white/10 bg-zinc-950 py-2 pl-3 pr-9 font-mono text-xs text-zinc-100 placeholder:text-zinc-600 outline-none focus:border-violet-500"
                  @paste="handleTokenPaste"
                  @input="handleTokenInput"
                />
                <button
                  type="button"
                  :aria-label="showToken ? 'Hide token' : 'Show token'"
                  :title="showToken ? 'Hide token' : 'Show token'"
                  class="absolute right-2 top-1/2 -translate-y-1/2 rounded-md p-1 text-zinc-500 transition hover:bg-zinc-800 hover:text-zinc-200"
                  @click="showToken = !showToken"
                >
                  <component :is="showToken ? EyeOff : Eye" class="h-3.5 w-3.5" />
                </button>
              </div>
              <p class="mt-1 text-[11px] text-zinc-500">
                Paste any Cloudflare dashboard command (macOS, Windows, Debian, Red Hat, Docker) or
                raw token — AirMic extracts the token automatically. Stored locally (0600) and
                passed via <code class="text-zinc-400">TUNNEL_TOKEN</code> env var.
              </p>
            </div>

            <!-- Ingress warning banner -->
            <div
              v-if="tunnelSnap?.ingressWarning"
              class="flex items-start gap-2 rounded-xl border border-amber-500/35 bg-amber-950/40 px-3 py-2 text-xs text-amber-200"
            >
              <AlertTriangle class="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-400" />
              <span>{{ tunnelSnap.ingressWarning }}</span>
            </div>

            <div>
              <div class="flex items-center justify-between gap-2">
                <span class="text-xs font-medium text-zinc-300">
                  Public Tunnel URL <span class="text-zinc-500">(optional override)</span>
                </span>
                <button
                  v-if="
                    tunnelSnap?.mode === 'managedToken' &&
                    tunnelSnap.activeUrl &&
                    tunnelUrl.trim() !== tunnelSnap.activeUrl
                  "
                  type="button"
                  class="rounded-md border border-sky-500/30 bg-sky-500/10 px-2 py-0.5 text-[11px] text-sky-300 hover:bg-sky-500/20"
                  @click="useDetectedUrl(tunnelSnap.activeUrl!)"
                >
                  Use detected: {{ tunnelSnap.activeUrl }}
                </button>
              </div>
              <input
                v-model="tunnelUrl"
                type="url"
                :placeholder="
                  tunnelSnap?.mode === 'managedToken' && tunnelSnap.activeUrl
                    ? `${tunnelSnap.activeUrl} (auto-detected)`
                    : 'https://airmic.yourdomain.com (auto-detected on connect)'
                "
                class="mt-1 w-full rounded-xl border border-white/10 bg-zinc-950 px-3 py-2 text-sm text-zinc-100 placeholder:text-zinc-600 outline-none focus:border-violet-500"
              />
            </div>
          </template>

          <!-- Quick Tunnel Info -->
          <template v-else>
            <div class="rounded-xl border border-white/8 bg-zinc-950/70 p-3 text-xs">
              <p class="text-zinc-300">
                Zero-account instant HTTPS tunnel (<code class="text-sky-300"
                  >*.trycloudflare.com</code
                >). The URL is temporary and rotates each time the tunnel restarts.
              </p>
              <div
                v-if="tunnelSnap?.mode === 'quickTunnel' && tunnelSnap.activeUrl"
                class="mt-2.5 flex items-center justify-between gap-2 rounded-lg border border-emerald-500/25 bg-emerald-500/5 px-2.5 py-1.5"
              >
                <code class="truncate font-mono text-xs text-emerald-300">
                  {{ tunnelSnap.activeUrl }}
                </code>
                <button
                  type="button"
                  class="inline-flex shrink-0 items-center gap-1 rounded-md border border-white/10 bg-zinc-800 px-2 py-1 text-[11px] text-zinc-200 hover:bg-zinc-700"
                  @click="copyText(tunnelSnap.activeUrl!, 'quick')"
                >
                  <component :is="copiedField === 'quick' ? Check : Copy" class="h-3 w-3" />
                  <span>{{ copiedField === 'quick' ? 'Copied' : 'Copy' }}</span>
                </button>
              </div>
            </div>
          </template>

          <!-- Protocol & Auto-Start + Binary Row -->
          <div class="grid grid-cols-2 gap-3">
            <label class="block">
              <span class="text-xs font-medium text-zinc-300">Transport Protocol</span>
              <select
                v-model="tunnelProtocol"
                class="mt-1 w-full rounded-xl border border-white/10 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 outline-none focus:border-violet-500"
              >
                <option value="auto">Auto (QUIC + HTTP/2 fallback)</option>
                <option value="http2">HTTP/2 (TCP 443 · strict firewalls)</option>
                <option value="quic">QUIC (UDP 7844)</option>
              </select>
            </label>

            <label class="flex items-center gap-2 pt-5 text-xs text-zinc-300">
              <input v-model="autoStartTunnel" type="checkbox" class="h-4 w-4 rounded" />
              <span>Auto-start tunnel with server</span>
            </label>
          </div>

          <div
            class="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-white/8 bg-zinc-950/60 px-3 py-2 text-xs"
          >
            <div class="flex min-w-0 flex-wrap items-center gap-1.5">
              <span class="font-medium text-zinc-300">cloudflared:</span>
              <span class="text-zinc-400">{{ binaryLabel }}</span>
              <span
                v-if="store.checkingCloudflaredUpdate"
                class="text-[11px] text-zinc-500"
              >
                Checking...
              </span>
              <span
                v-else-if="tunnelSnap?.binary.updateAvailable && tunnelSnap.binary.latestVersion"
                class="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-300"
              >
                Update v{{ tunnelSnap.binary.latestVersion }}
              </span>
              <span
                v-else-if="
                  tunnelSnap?.binary.installed &&
                  tunnelSnap.binary.latestVersion &&
                  !tunnelSnap.binary.updateAvailable
                "
                class="rounded bg-emerald-500/10 px-1.5 py-0.5 text-[10px] font-medium text-emerald-400"
              >
                Up to date
              </span>
            </div>
            <button
              type="button"
              :disabled="store.busyAction"
              class="inline-flex shrink-0 items-center gap-1 rounded-lg border px-2.5 py-1 text-[11px] font-medium transition disabled:opacity-50"
              :class="
                tunnelSnap?.binary.updateAvailable
                  ? 'border-amber-500/40 bg-amber-500/15 text-amber-200 hover:bg-amber-500/25'
                  : 'border-white/10 bg-zinc-800 text-zinc-200 hover:bg-zinc-700'
              "
              @click="handleInstallOrUpdate"
            >
              <Download class="h-3 w-3" />
              <span>
                {{
                  tunnelSnap?.binary.updateAvailable && tunnelSnap.binary.latestVersion
                    ? `Update to v${tunnelSnap.binary.latestVersion}`
                    : tunnelSnap?.binary.installed
                      ? 'Update'
                      : 'Download'
                }}
              </span>
            </button>
          </div>
        </template>

        <p v-if="displayedModalError" class="text-xs text-rose-400">
          {{ displayedModalError }}
        </p>

        <!-- Shared Local Server & Passcode Settings -->
        <div class="space-y-3 border-t border-white/8 pt-3">
          <div class="grid grid-cols-2 gap-3">
            <label class="block">
              <span class="text-xs font-medium text-zinc-300">Local Server Port</span>
              <input
                v-model.number="port"
                type="number"
                min="1024"
                max="65535"
                class="mt-1 w-full rounded-xl border border-white/10 bg-zinc-950 px-3 py-2 font-mono text-sm text-zinc-100 outline-none focus:border-violet-500"
              />
            </label>
            <label class="flex items-center gap-2.5 pt-6 text-xs text-zinc-300">
              <input v-model="bindAll" type="checkbox" class="h-4 w-4 rounded" />
              <span>Bind <code class="text-zinc-400">0.0.0.0</code> (vs 127.0.0.1)</span>
            </label>
          </div>

          <!-- Passcode (read-only & unmasked so field and QR stay in lockstep) -->
          <div>
            <span class="text-xs font-medium text-zinc-300">Stream Passcode</span>
            <div class="mt-1 flex items-center gap-2">
              <input
                :value="store.state?.streamPasscode ?? ''"
                type="text"
                readonly
                aria-label="Stream Passcode"
                class="w-full cursor-text select-all rounded-xl border border-white/10 bg-zinc-950 px-3 py-2 font-mono text-sm tracking-wider text-zinc-100 outline-none focus:border-violet-500"
              />
              <button
                type="button"
                title="Copy passcode"
                aria-label="Copy passcode"
                class="rounded-xl border border-white/10 bg-zinc-800 p-2 text-zinc-300 hover:bg-zinc-700"
                @click="copyText(store.state?.streamPasscode ?? '', 'passcode')"
              >
                <component
                  :is="copiedField === 'passcode' ? Check : Copy"
                  class="h-4 w-4 text-emerald-400"
                />
              </button>
              <button
                type="button"
                title="Regenerate passcode"
                aria-label="Regenerate passcode"
                class="rounded-xl border border-white/10 bg-zinc-800 p-2 text-zinc-300 hover:bg-zinc-700"
                @click="store.regeneratePasscode()"
              >
                <RefreshCw class="h-4 w-4" />
              </button>
            </div>
          </div>

          <label class="flex items-center gap-2 text-xs text-zinc-300">
            <input v-model="autoStart" type="checkbox" class="h-4 w-4 rounded" />
            <span>Auto-start server on app launch</span>
          </label>
        </div>

        <div class="flex items-center gap-3 pt-1">
          <button
            type="button"
            class="flex-1 rounded-xl bg-violet-600 px-4 py-2.5 text-xs font-semibold text-white transition hover:bg-violet-500"
            @click="saveAll"
          >
            {{ savedNotice ? 'Saved & Applied' : 'Save & Apply' }}
          </button>
        </div>
      </div>

      <!-- QR Code Card -->
      <div
        class="flex flex-col items-center justify-between rounded-2xl border border-white/8 bg-zinc-950/70 p-4"
      >
        <div class="text-center">
          <p class="text-xs font-medium text-zinc-200">Scan on Phone</p>
          <p class="text-[11px] text-zinc-500">Key stays in #hash fragment</p>
        </div>

        <!-- White quiet-zone required for reliable dark-mode camera QR scanning -->
        <div
          class="my-3 flex h-40 w-40 items-center justify-center rounded-xl bg-white p-2.5 shadow-inner"
        >
          <svg
            v-if="qrData"
            :viewBox="qrData.viewBox"
            role="img"
            aria-label="Pairing QR code"
            shape-rendering="crispEdges"
            class="h-full w-full"
          >
            <path :d="qrData.path" fill="#09090b" />
          </svg>
        </div>

        <div class="w-full space-y-2.5 text-center">
          <p
            v-if="magicHostDisplay?.isLocalOnly"
            class="rounded-lg border border-amber-500/30 bg-amber-500/10 px-2 py-1 text-[11px] text-amber-300"
          >
            Local-only URL — start tunnel or set Public URL
          </p>
          <p
            v-else-if="magicHostDisplay"
            class="truncate font-mono text-[11px] text-sky-300"
            :title="magicHostDisplay.origin"
          >
            {{ magicHostDisplay.origin }}
          </p>

          <button
            type="button"
            class="inline-flex w-full items-center justify-center gap-1.5 rounded-xl border border-white/10 bg-zinc-800 px-3 py-2 text-xs font-medium text-zinc-200 hover:bg-zinc-700"
            @click="copyText(store.state?.magicLink ?? '', 'magic')"
          >
            <component :is="copiedField === 'magic' ? Check : Copy" class="h-3.5 w-3.5 text-emerald-400" />
            <span>{{ copiedField === 'magic' ? 'Magic Link Copied' : 'Copy Magic Link' }}</span>
          </button>
        </div>
      </div>
    </div>
  </dialog>
</template>
