<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { encode } from 'uqr';
import { Check, Copy, RefreshCw, X } from '@lucide/vue';
import { useDesktopStore } from '@/stores/desktopStore';

const store = useDesktopStore();
const dialogRef = ref<HTMLDialogElement | null>(null);

const port = ref(8443);
const bindAll = ref(false);
const tunnelUrl = ref('');
const autoStart = ref(true);
const copiedField = ref<string | null>(null);
const savedNotice = ref(false);
const portError = ref<string | null>(null);
let backdropDownOutside = false;

watch(
  () => store.pairingModalOpen,
  (open) => {
    const dlg = dialogRef.value;
    if (!dlg) return;
    if (open) {
      portError.value = null;
      if (store.state) {
        port.value = store.state.config.serverPort;
        bindAll.value = store.state.config.bindAllInterfaces;
        tunnelUrl.value = store.state.config.publicTunnelUrl;
        autoStart.value = store.state.config.autoStartServer;
      }
      if (!dlg.open) dlg.showModal();
    } else if (dlg.open) {
      dlg.close();
    }
  },
);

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

async function saveNetwork() {
  portError.value = null;
  const p = Number(port.value);
  if (!Number.isInteger(p) || p < 1024 || p > 65535) {
    portError.value = 'Port must be an integer between 1024 and 65535.';
    return;
  }
  const ok = await store.updateServerSettings(p, bindAll.value, tunnelUrl.value, autoStart.value);
  if (ok) {
    savedNotice.value = true;
    window.setTimeout(() => {
      savedNotice.value = false;
    }, 1800);
  }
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
</script>

<template>
  <dialog
    ref="dialogRef"
    aria-labelledby="pairing-dialog-title"
    class="m-auto w-full max-w-2xl rounded-2xl border border-white/10 bg-zinc-900 p-0 text-zinc-100 shadow-2xl"
    @close="store.pairingModalOpen = false"
    @pointerdown="handleBackdropPointerDown"
    @pointerup="handleBackdropPointerUp"
  >
    <div class="flex items-center justify-between border-b border-white/8 px-6 py-4">
      <div>
        <h1 id="pairing-dialog-title" class="text-base font-semibold text-zinc-100">
          Cloudflare Tunnel &amp; Mobile Pairing
        </h1>
        <p class="text-xs text-zinc-400">
          <template v-if="store.isWindows">
            Point native <code class="text-violet-300">cloudflared</code> to
            <code class="text-sky-300">http://127.0.0.1:{{ port }}</code> (or Docker to the
            origin below).
          </template>
          <template v-else>
            Point your OrbStack <code class="text-violet-300">cloudflared</code> ingress to the
            origin below.
          </template>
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

    <div class="grid gap-5 p-6 md:grid-cols-[1fr_210px]">
      <div class="space-y-4">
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

        <!-- Port & Bind -->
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

        <p v-if="portError" class="text-xs text-rose-400">{{ portError }}</p>

        <!-- Public Tunnel URL -->
        <label class="block">
          <span class="text-xs font-medium text-zinc-300">Public Cloudflare Tunnel URL</span>
          <input
            v-model="tunnelUrl"
            type="url"
            placeholder="https://airmic.yourdomain.com"
            class="mt-1 w-full rounded-xl border border-white/10 bg-zinc-950 px-3 py-2 text-sm text-zinc-100 placeholder:text-zinc-600 outline-none focus:border-violet-500"
          />
        </label>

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
              <component :is="copiedField === 'passcode' ? Check : Copy" class="h-4 w-4 text-emerald-400" />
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

        <div class="flex items-center gap-3 pt-1">
          <button
            type="button"
            class="flex-1 rounded-xl bg-violet-600 px-4 py-2.5 text-xs font-semibold text-white transition hover:bg-violet-500"
            @click="saveNetwork"
          >
            {{ savedNotice ? 'Saved & Applied' : 'Save & Apply' }}
          </button>
        </div>
      </div>

      <!-- QR Code Card -->
      <div class="flex flex-col items-center justify-between rounded-2xl border border-white/8 bg-zinc-950/70 p-4">
        <div class="text-center">
          <p class="text-xs font-medium text-zinc-200">Scan on Phone</p>
          <p class="text-[11px] text-zinc-500">Key stays in #hash fragment</p>
        </div>

        <!-- White quiet-zone required for reliable dark-mode camera QR scanning -->
        <div class="my-3 flex h-40 w-40 items-center justify-center rounded-xl bg-white p-2.5 shadow-inner">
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
  </dialog>
</template>
