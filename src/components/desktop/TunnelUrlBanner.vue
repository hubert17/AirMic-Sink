<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue';
import { encode } from 'uqr';
import { Check, Copy, QrCode, X } from '@lucide/vue';
import { useDesktopStore } from '@/stores/desktopStore';

const store = useDesktopStore();
const qrDialogRef = ref<HTMLDialogElement | null>(null);
const qrOpen = ref(false);
const copied = ref(false);
let copiedTimer = 0;
let backdropDownOutside = false;

const mode = computed(() => store.state?.config.tunnelMode ?? 'external');
const tunnel = computed(() => store.state?.tunnel);

const publicUrl = computed(() => {
  const m = mode.value;
  if (m === 'quickTunnel') {
    if (
      tunnel.value?.mode === 'quickTunnel' &&
      (tunnel.value.status === 'connected' || tunnel.value.status === 'starting')
    ) {
      return tunnel.value.activeUrl ?? '';
    }
    return '';
  }
  if (m === 'managedToken') {
    const configured = store.state?.config.publicTunnelUrl?.trim();
    if (configured) return configured;
    return tunnel.value?.mode === 'managedToken' ? (tunnel.value.activeUrl ?? '') : '';
  }
  return store.state?.config.publicTunnelUrl?.trim() || '';
});

const isStartingOrDownloading = computed(() => {
  if (mode.value === 'external') return false;
  const s = tunnel.value?.status;
  return s === 'downloading' || s === 'starting';
});

const visible = computed(() => {
  if (isStartingOrDownloading.value) return true;
  const hasUrl = Boolean(publicUrl.value);
  if (!hasUrl) return false;
  if (mode.value === 'quickTunnel') return true;
  if (mode.value === 'managedToken') {
    return tunnel.value?.status === 'connected' || Boolean(store.state?.serverRunning);
  }
  return Boolean(store.state?.serverRunning);
});

const modeLabel = computed(() => {
  switch (mode.value) {
    case 'quickTunnel':
      return 'Quick Tunnel';
    case 'managedToken':
      return 'Built-in Tunnel';
    default:
      return 'Public Tunnel';
  }
});

const statusMessage = computed(() => {
  const t = tunnel.value;
  if (t?.status === 'downloading') {
    return t.downloadProgressPct !== null
      ? `Downloading cloudflared (${t.downloadProgressPct}%)...`
      : 'Downloading cloudflared...';
  }
  if (mode.value === 'quickTunnel') {
    return 'Starting Quick Tunnel...';
  }
  return 'Connecting tunnel...';
});

const magicLink = computed(() => store.state?.magicLink ?? '');

const isAmberPending = computed(() => isStartingOrDownloading.value && !publicUrl.value);

const qrData = computed(() => {
  const link = magicLink.value;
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

watch(qrOpen, (open) => {
  const dlg = qrDialogRef.value;
  if (!dlg) return;
  if (open) {
    if (!dlg.open) dlg.showModal();
  } else if (dlg.open) {
    dlg.close();
  }
});

onBeforeUnmount(() => {
  clearTimeout(copiedTimer);
});

async function copyMagicLink() {
  const link = magicLink.value;
  if (!link) return;
  const ok = await store.copyToClipboard(link);
  if (!ok) return;
  copied.value = true;
  clearTimeout(copiedTimer);
  copiedTimer = window.setTimeout(() => {
    copied.value = false;
  }, 1500);
}

function isOutsideDialog(e: PointerEvent): boolean {
  const dlg = qrDialogRef.value;
  if (!dlg) return false;
  const r = dlg.getBoundingClientRect();
  return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
}

function handleBackdropPointerDown(e: PointerEvent) {
  backdropDownOutside = isOutsideDialog(e);
}

function handleBackdropPointerUp(e: PointerEvent) {
  if (backdropDownOutside && isOutsideDialog(e)) {
    qrOpen.value = false;
  }
  backdropDownOutside = false;
}
</script>

<template>
  <section
    v-if="visible"
    class="flex items-center justify-between gap-3 rounded-2xl border px-4 py-2.5 backdrop-blur-xl transition"
    :class="
      isAmberPending
        ? 'border-amber-500/25 bg-amber-500/[0.06]'
        : mode === 'external'
          ? 'border-sky-500/25 bg-sky-500/[0.06]'
          : 'border-emerald-500/25 bg-emerald-500/[0.06]'
    "
  >
    <div class="flex min-w-0 flex-1 items-center gap-2.5">
      <span
        class="h-2 w-2 shrink-0 rounded-full"
        :class="
          isAmberPending
            ? 'animate-pulse bg-amber-400'
            : mode === 'external'
              ? 'bg-sky-400'
              : 'bg-emerald-400'
        "
      />
      <span
        class="shrink-0 rounded-md px-2 py-0.5 text-[11px] font-medium"
        :class="
          isAmberPending
            ? 'bg-amber-500/15 text-amber-300'
            : mode === 'external'
              ? 'bg-sky-500/15 text-sky-300'
              : 'bg-emerald-500/15 text-emerald-300'
        "
      >
        {{ modeLabel }}
      </span>
      <code
        v-if="publicUrl"
        class="min-w-0 truncate font-mono text-xs"
        :class="mode === 'external' ? 'text-sky-300' : 'text-emerald-300'"
        :title="publicUrl"
      >
        {{ publicUrl }}
      </code>
      <span v-else class="truncate text-xs text-amber-200">
        {{ statusMessage }}
      </span>
    </div>

    <div v-if="publicUrl" class="flex shrink-0 items-center gap-2">
      <button
        type="button"
        title="Copy Magic Link (auto-fills passcode)"
        class="inline-flex items-center gap-1.5 rounded-xl border border-white/10 bg-zinc-900/80 px-2.5 py-1.5 text-xs font-medium text-zinc-200 transition hover:border-white/20 hover:bg-zinc-800"
        @click="copyMagicLink"
      >
        <component :is="copied ? Check : Copy" class="h-3.5 w-3.5 text-emerald-400" />
        <span>{{ copied ? 'Copied' : 'Copy Link' }}</span>
      </button>

      <button
        type="button"
        title="Show Pairing QR Code"
        class="inline-flex items-center gap-1.5 rounded-xl border border-white/10 bg-zinc-900/80 px-2.5 py-1.5 text-xs font-medium text-zinc-200 transition hover:border-violet-400/40 hover:bg-zinc-800"
        @click="qrOpen = true"
      >
        <QrCode class="h-3.5 w-3.5 text-violet-300" />
        <span>Show QR</span>
      </button>
    </div>

    <dialog
      ref="qrDialogRef"
      aria-labelledby="quick-qr-title"
      class="m-auto w-full max-w-xs rounded-2xl border border-white/10 bg-zinc-900 p-0 text-zinc-100 shadow-2xl"
      @close="qrOpen = false"
      @pointerdown="handleBackdropPointerDown"
      @pointerup="handleBackdropPointerUp"
    >
      <div class="flex items-center justify-between border-b border-white/8 px-4 py-3">
        <div class="min-w-0">
          <h2 id="quick-qr-title" class="text-sm font-semibold text-zinc-100">
            {{ modeLabel }}
          </h2>
          <p class="truncate font-mono text-[11px] text-emerald-300" :title="publicUrl">
            {{ publicUrl }}
          </p>
        </div>
        <button
          type="button"
          aria-label="Close QR dialog"
          class="rounded-lg p-1 text-zinc-400 transition hover:bg-zinc-800 hover:text-zinc-100"
          @click="qrOpen = false"
        >
          <X class="h-4 w-4" />
        </button>
      </div>

      <div class="flex flex-col items-center gap-3 p-5 text-center">
        <div class="flex h-52 w-52 items-center justify-center rounded-xl bg-white p-3 shadow-inner">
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

        <p class="text-[11px] text-zinc-400">
          Scan on phone — passcode auto-fills from <code class="text-zinc-300">#key</code> fragment
        </p>

        <button
          type="button"
          class="inline-flex w-full items-center justify-center gap-1.5 rounded-xl border border-white/10 bg-zinc-800 px-3 py-2 text-xs font-medium text-zinc-200 transition hover:bg-zinc-700"
          @click="copyMagicLink"
        >
          <component :is="copied ? Check : Copy" class="h-3.5 w-3.5 text-emerald-400" />
          <span>{{ copied ? 'Magic Link Copied' : 'Copy Magic Link' }}</span>
        </button>
      </div>
    </dialog>
  </section>
</template>
