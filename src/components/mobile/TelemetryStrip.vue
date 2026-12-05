<script setup lang="ts">
import { useMobileStore } from '@/stores/mobileStore';

const store = useMobileStore();
</script>

<template>
  <section class="grid grid-cols-2 gap-2.5 rounded-3xl border border-white/8 bg-zinc-900/60 p-4 sm:grid-cols-4">
    <div class="rounded-2xl border border-white/8 bg-zinc-950/60 p-2.5">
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

    <div class="rounded-2xl border border-white/8 bg-zinc-950/60 p-2.5">
      <div class="text-[10px] uppercase tracking-wider text-zinc-500">RTT</div>
      <div class="mt-0.5 font-mono text-xs font-semibold tabular-nums text-sky-300">
        {{ store.clientRttMs > 0 ? `${store.clientRttMs} ms` : '—' }}
      </div>
    </div>

    <div class="rounded-2xl border border-white/8 bg-zinc-950/60 p-2.5">
      <div class="text-[10px] uppercase tracking-wider text-zinc-500">Jitter / Loss</div>
      <div class="mt-0.5 font-mono text-xs font-semibold tabular-nums text-zinc-200">
        {{
          store.remoteTelemetry
            ? `${store.remoteTelemetry.jitterMs.toFixed(1)}ms · ${store.remoteTelemetry.packetLossPct.toFixed(1)}%`
            : '—'
        }}
      </div>
    </div>

    <div class="rounded-2xl border border-white/8 bg-zinc-950/60 p-2.5">
      <div class="text-[10px] uppercase tracking-wider text-zinc-500">Buffer / Return</div>
      <div class="mt-0.5 font-mono text-xs font-semibold tabular-nums text-violet-300">
        {{
          store.remoteTelemetry
            ? `${store.remoteTelemetry.bufferFillMs.toFixed(0)} ms`
            : '—'
        }}
        · {{ store.returnAudioActive ? '2-Way' : '1-Way' }}
      </div>
    </div>
  </section>
</template>
