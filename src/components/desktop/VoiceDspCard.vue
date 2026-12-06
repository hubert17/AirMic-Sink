<script setup lang="ts">
import { computed, ref } from 'vue';
import { Gauge, Sliders } from '@lucide/vue';
import { useBufferSparkline } from '@/composables/useAudioMeter';
import { useDesktopStore } from '@/stores/desktopStore';
import type { DspSettings } from '@/types/airmic';

const store = useDesktopStore();
const sparkCanvas = ref<HTMLCanvasElement | null>(null);

const fillMs = computed(() => store.telemetry.bufferFillMs);
const targetMs = computed(() => store.telemetry.targetBufferMs);

useBufferSparkline(sparkCanvas, fillMs, targetMs);

function toggleDsp(key: keyof DspSettings) {
  const cur = store.state?.config.dsp;
  if (!cur) return;
  void store.setDspSettings({ ...cur, [key]: !cur[key] });
}
</script>

<template>
  <section class="rounded-2xl border border-white/8 bg-zinc-900/75 p-5">
    <div class="flex flex-wrap items-center justify-between gap-2">
      <div class="flex items-center gap-2">
        <Sliders class="h-4 w-4 text-violet-400" />
        <h2 class="text-sm font-semibold text-zinc-100">Jitter Buffer &amp; Voice DSP</h2>
      </div>
      <button
        type="button"
        :disabled="
          !store.state?.sessionStatus.startsWith('Streaming') ||
          (!store.hasUpstream && !store.state?.config.inputCaptureUid)
        "
        :title="
          !store.hasUpstream && !store.state?.config.inputCaptureUid
            ? 'Enable Return Audio Capture (or Test Loopback on phone) first to measure acoustic latency'
            : 'Measure end-to-end acoustic round-trip latency'
        "
        class="inline-flex items-center gap-1.5 rounded-lg border border-white/10 bg-zinc-800/80 px-2.5 py-1 text-xs text-zinc-200 transition hover:bg-zinc-800 disabled:opacity-40"
        @click="store.runLatencyProbe()"
      >
        <Gauge class="h-3.5 w-3.5 text-sky-400" />
        <span>Measure Acoustic Latency</span>
      </button>
    </div>

    <!-- Live Telemetry Strip -->
    <div class="mt-4 grid grid-cols-2 gap-2.5 sm:grid-cols-4">
      <div class="rounded-xl border border-white/8 bg-zinc-950/60 p-3">
        <div class="text-[11px] text-zinc-500">Buffer / Target</div>
        <div class="mt-0.5 font-mono text-sm font-semibold tabular-nums text-sky-300">
          {{ store.telemetry.bufferFillMs.toFixed(0) }} /
          {{ store.telemetry.targetBufferMs.toFixed(0) }} ms
        </div>
      </div>
      <div class="rounded-xl border border-white/8 bg-zinc-950/60 p-3">
        <div class="text-[11px] text-zinc-500">Jitter / Loss</div>
        <div class="mt-0.5 font-mono text-sm font-semibold tabular-nums text-zinc-200">
          {{ store.telemetry.jitterMs.toFixed(1) }} ms ·
          {{ store.telemetry.packetLossPct.toFixed(1) }}%
        </div>
      </div>
      <div class="rounded-xl border border-white/8 bg-zinc-950/60 p-3">
        <div class="text-[11px] text-zinc-500">FEC / PLC / Underruns</div>
        <div class="mt-0.5 font-mono text-sm font-semibold tabular-nums text-emerald-300">
          {{ store.telemetry.fecRecovered }} / {{ store.telemetry.plcFrames }} /
          {{ store.telemetry.underruns }}
        </div>
      </div>
      <div class="rounded-xl border border-white/8 bg-zinc-950/60 p-3">
        <div class="text-[11px] text-zinc-500">Frame / Acoustic RTT</div>
        <div class="mt-0.5 font-mono text-sm font-semibold tabular-nums text-violet-300">
          {{ store.telemetry.activeFrameMs }} ms ·
          {{
            store.telemetry.measuredAcousticRttMs !== null
              ? `${store.telemetry.measuredAcousticRttMs.toFixed(0)} ms`
              : '—'
          }}
        </div>
      </div>
    </div>

    <!-- Buffer Depth Sparkline -->
    <div class="mt-3 overflow-hidden rounded-xl border border-white/8 bg-zinc-950/70 p-2">
      <canvas ref="sparkCanvas" width="640" height="44" class="h-11 w-full" />
    </div>

    <!-- DSP Switches -->
    <div class="mt-4 grid gap-2.5 sm:grid-cols-3">
      <button
        type="button"
        class="flex items-center justify-between rounded-xl border px-3.5 py-2.5 text-left transition"
        :class="
          store.state?.config.dsp.hpfEnabled
            ? 'border-violet-500/40 bg-violet-500/10 text-zinc-100'
            : 'border-white/8 bg-zinc-950/50 text-zinc-400'
        "
        @click="toggleDsp('hpfEnabled')"
      >
        <div>
          <div class="text-xs font-semibold">80 Hz High-Pass</div>
          <div class="text-[11px] text-zinc-500">Cuts desk &amp; breath rumble</div>
        </div>
        <span class="font-mono text-[11px]">
          {{ store.state?.config.dsp.hpfEnabled ? 'ON' : 'OFF' }}
        </span>
      </button>

      <button
        type="button"
        class="flex items-center justify-between rounded-xl border px-3.5 py-2.5 text-left transition"
        :class="
          store.state?.config.dsp.rnnoiseEnabled
            ? 'border-violet-500/40 bg-violet-500/10 text-zinc-100'
            : 'border-white/8 bg-zinc-950/50 text-zinc-400'
        "
        @click="toggleDsp('rnnoiseEnabled')"
      >
        <div>
          <div class="text-xs font-semibold">RNNoise AI (+10 ms)</div>
          <div class="text-[11px] text-zinc-500">Best with browser NS off</div>
        </div>
        <span class="font-mono text-[11px]">
          {{ store.state?.config.dsp.rnnoiseEnabled ? 'ON' : 'OFF' }}
        </span>
      </button>

      <button
        type="button"
        class="flex items-center justify-between rounded-xl border px-3.5 py-2.5 text-left transition"
        :class="
          store.state?.config.dsp.limiterEnabled
            ? 'border-violet-500/40 bg-violet-500/10 text-zinc-100'
            : 'border-white/8 bg-zinc-950/50 text-zinc-400'
        "
        @click="toggleDsp('limiterEnabled')"
      >
        <div>
          <div class="text-xs font-semibold">Compressor &amp; Limiter</div>
          <div class="text-[11px] text-zinc-500">-1 dBFS broadcast ceiling</div>
        </div>
        <span class="font-mono text-[11px]">
          {{ store.state?.config.dsp.limiterEnabled ? 'ON' : 'OFF' }}
        </span>
      </button>
    </div>
  </section>
</template>
