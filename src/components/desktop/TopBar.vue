<script setup lang="ts">
import { computed } from 'vue';
import { Power, QrCode, Radio } from '@lucide/vue';
import { useDesktopStore } from '@/stores/desktopStore';

const store = useDesktopStore();
const appVersion = typeof __APP_VERSION__ !== 'undefined' ? __APP_VERSION__ : '2.1.1';

const tunnelIndicator = computed(() => {
  const mode = store.state?.config.tunnelMode ?? 'external';
  const status = store.state?.tunnel.status ?? 'disabled';
  if (mode === 'external' && status === 'disabled') {
    return null;
  }
  switch (status) {
    case 'connected':
      return {
        dotClass: 'bg-emerald-400',
        title: `Tunnel connected (${mode === 'quickTunnel' ? 'Quick Tunnel' : 'Built-in Token'})`,
      };
    case 'downloading':
    case 'starting':
      return {
        dotClass: 'animate-pulse bg-amber-400',
        title: status === 'downloading' ? 'Downloading cloudflared...' : 'Tunnel connecting...',
      };
    case 'error':
      return {
        dotClass: 'bg-rose-400',
        title: store.state?.tunnel.lastError || 'Tunnel error',
      };
    case 'stopped':
      return {
        dotClass: 'bg-zinc-500',
        title: 'Built-in tunnel stopped',
      };
    default:
      return null;
  }
});
</script>

<template>
  <header
    class="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-white/8 bg-zinc-900/75 px-5 py-3.5 backdrop-blur-xl"
  >
    <div class="flex items-center gap-3">
      <img
        src="/airmic-icon.png"
        alt="AirMic"
        class="h-10 w-10 rounded-xl ring-1 ring-white/15"
      />
      <div>
        <div class="flex items-center gap-2">
          <h1 class="text-base font-semibold tracking-tight text-zinc-100">AirMic-Sink</h1>
          <span
            class="rounded-md bg-zinc-800/90 px-1.5 py-0.5 font-mono text-[11px] text-zinc-400"
          >
            v{{ appVersion }}
          </span>
        </div>
        <p class="text-xs text-zinc-400">Ultra-Low-Latency WebRTC Mic</p>
      </div>
    </div>

    <div class="flex items-center gap-2.5">
      <!-- Status Pill -->
      <div
        class="flex items-center gap-2 rounded-full border px-3 py-1.5 text-xs font-medium"
        :class="
          store.state?.sessionStatus.startsWith('Streaming')
            ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-300'
            : store.state?.serverRunning
              ? 'border-sky-500/30 bg-sky-500/10 text-sky-300'
              : 'border-zinc-700/80 bg-zinc-800/70 text-zinc-400'
        "
      >
        <span
          class="h-2 w-2 rounded-full"
          :class="
            store.state?.sessionStatus.startsWith('Streaming')
              ? 'animate-pulse bg-emerald-400'
              : store.state?.serverRunning
                ? 'bg-sky-400'
                : 'bg-zinc-500'
          "
        />
        <span>{{ store.state?.sessionStatus ?? 'Loading...' }}</span>
      </div>

      <!-- QR / Tunnel Pairing Button -->
      <button
        type="button"
        :title="tunnelIndicator?.title ?? 'Configure Cloudflare Tunnel & Mobile Pairing'"
        class="inline-flex items-center gap-1.5 rounded-xl border border-white/10 bg-zinc-800/80 px-3 py-1.5 text-xs font-medium text-zinc-200 transition hover:border-violet-400/40 hover:bg-zinc-800"
        @click="store.pairingModalOpen = true"
      >
        <QrCode class="h-3.5 w-3.5 text-violet-300" />
        <span>Pair / Tunnel</span>
        <span
          v-if="tunnelIndicator"
          class="h-2 w-2 rounded-full"
          :class="tunnelIndicator.dotClass"
        />
      </button>

      <!-- Start / Stop Embedded Server -->
      <button
        type="button"
        :disabled="store.busyAction || !store.state?.config.outputSinkUid"
        class="inline-flex items-center gap-1.5 rounded-xl px-3.5 py-1.5 text-xs font-semibold transition disabled:cursor-not-allowed disabled:opacity-45"
        :class="
          store.state?.serverRunning
            ? 'border border-rose-500/30 bg-rose-500/15 text-rose-200 hover:bg-rose-500/25'
            : 'bg-violet-600 text-white shadow-sm shadow-violet-950 hover:bg-violet-500'
        "
        @click="store.toggleServer()"
      >
        <component :is="store.state?.serverRunning ? Power : Radio" class="h-3.5 w-3.5" />
        <span>{{ store.state?.serverRunning ? 'Stop Server' : 'Start Server' }}</span>
      </button>
    </div>
  </header>
</template>
