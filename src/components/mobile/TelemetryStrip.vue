<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from 'vue';
import { Info } from '@lucide/vue';
import { useMobileStore } from '@/stores/mobileStore';

type MetricKey = 'rtt' | 'jitter' | 'buffer';

const store = useMobileStore();
const openHelp = ref<MetricKey | null>(null);

function toggleHelp(key: MetricKey) {
  openHelp.value = openHelp.value === key ? null : key;
}

function closeHelp() {
  openHelp.value = null;
}

function onKeyDown(ev: KeyboardEvent) {
  if (ev.key === 'Escape') closeHelp();
}

onMounted(() => {
  document.addEventListener('click', closeHelp);
  document.addEventListener('keydown', onKeyDown);
});

onBeforeUnmount(() => {
  document.removeEventListener('click', closeHelp);
  document.removeEventListener('keydown', onKeyDown);
});
</script>

<template>
  <section class="grid grid-cols-2 gap-2.5 sm:grid-cols-4">
    <div class="rounded-2xl border border-white/8 bg-zinc-900/70 p-2.5">
      <div class="text-[10px] uppercase tracking-wider text-zinc-500">WebRTC</div>
      <div
        class="mt-0.5 font-mono text-xs font-semibold capitalize"
        :class="
          store.webrtcState === 'connected'
            ? 'text-emerald-400'
            : store.webrtcState === 'failed'
              ? 'text-rose-400'
              : 'text-amber-300'
        "
      >
        {{ store.webrtcState }}
      </div>
    </div>

    <div class="relative rounded-2xl border border-white/8 bg-zinc-900/70 p-2.5">
      <div class="flex items-center justify-between gap-1">
        <span class="text-[10px] uppercase tracking-wider text-zinc-500">RTT</span>
        <button
          type="button"
          aria-label="What is RTT?"
          class="rounded p-0.5 text-zinc-500 transition hover:text-zinc-200"
          @click.stop="toggleHelp('rtt')"
        >
          <Info class="h-3 w-3" />
        </button>
      </div>
      <div class="mt-0.5 font-mono text-xs font-semibold tabular-nums text-sky-300">
        {{ store.clientRttMs > 0 ? `${store.clientRttMs} ms` : '—' }}
      </div>
      <div
        v-if="openHelp === 'rtt'"
        role="tooltip"
        class="absolute bottom-full right-0 z-20 mb-2 w-52 rounded-xl border border-white/12 bg-zinc-900 p-2.5 text-[11px] leading-snug text-zinc-300 shadow-xl sm:left-1/2 sm:right-auto sm:-translate-x-1/2"
        @click.stop
      >
        Round-trip network time between your phone and computer. Lower values feel snappier in live
        calls.
      </div>
    </div>

    <div class="relative rounded-2xl border border-white/8 bg-zinc-900/70 p-2.5">
      <div class="flex items-center justify-between gap-1">
        <span class="text-[10px] uppercase tracking-wider text-zinc-500">Jitter</span>
        <button
          type="button"
          aria-label="What is Jitter?"
          class="rounded p-0.5 text-zinc-500 transition hover:text-zinc-200"
          @click.stop="toggleHelp('jitter')"
        >
          <Info class="h-3 w-3" />
        </button>
      </div>
      <div class="mt-0.5 font-mono text-xs font-semibold tabular-nums text-zinc-200">
        {{ store.remoteTelemetry ? `${store.remoteTelemetry.jitterMs.toFixed(1)} ms` : '—' }}
      </div>
      <div
        v-if="openHelp === 'jitter'"
        role="tooltip"
        class="absolute bottom-full left-0 z-20 mb-2 w-52 rounded-xl border border-white/12 bg-zinc-900 p-2.5 text-[11px] leading-snug text-zinc-300 shadow-xl sm:left-1/2 sm:-translate-x-1/2"
        @click.stop
      >
        Variation in audio packet arrival timing over Wi-Fi or 5G. Lower and steadier means fewer
        glitches.
        <span v-if="store.remoteTelemetry" class="mt-1 block text-zinc-400">
          Packet loss: {{ store.remoteTelemetry.packetLossPct.toFixed(1) }}%
        </span>
      </div>
    </div>

    <div class="relative rounded-2xl border border-white/8 bg-zinc-900/70 p-2.5">
      <div class="flex items-center justify-between gap-1">
        <span class="text-[10px] uppercase tracking-wider text-zinc-500">Buffer</span>
        <button
          type="button"
          aria-label="What is Buffer?"
          class="rounded p-0.5 text-zinc-500 transition hover:text-zinc-200"
          @click.stop="toggleHelp('buffer')"
        >
          <Info class="h-3 w-3" />
        </button>
      </div>
      <div class="mt-0.5 font-mono text-xs font-semibold tabular-nums text-violet-300">
        {{ store.remoteTelemetry ? `${store.remoteTelemetry.bufferFillMs.toFixed(0)} ms` : '—' }}
      </div>
      <div
        v-if="openHelp === 'buffer'"
        role="tooltip"
        class="absolute bottom-full right-0 z-20 mb-2 w-52 rounded-xl border border-white/12 bg-zinc-900 p-2.5 text-[11px] leading-snug text-zinc-300 shadow-xl"
        @click.stop
      >
        Adaptive jitter buffer held by your computer to prevent audio dropouts before sending to the
        virtual mic.
      </div>
    </div>
  </section>
</template>
