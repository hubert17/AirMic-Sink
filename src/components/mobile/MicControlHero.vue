<script setup lang="ts">
import { computed, ref } from 'vue';
import { Mic, MicOff, Square, Volume2 } from '@lucide/vue';
import { useAudioMeter } from '@/composables/useAudioMeter';
import { useMobileStore } from '@/stores/mobileStore';

const store = useMobileStore();
const vuCanvas = ref<HTMLCanvasElement | null>(null);
const localVu = computed(() => (store.muted ? 0 : store.localVu));

useAudioMeter(vuCanvas, localVu, '#10b981');

function onMainTap() {
  if (store.pushToTalk) return;
  store.setMuted(!store.muted);
}

function onPttDown(ev: PointerEvent) {
  if (!store.pushToTalk) return;
  (ev.currentTarget as HTMLElement | null)?.setPointerCapture?.(ev.pointerId);
  store.setMuted(false);
}

function onPttUp() {
  if (!store.pushToTalk) return;
  store.setMuted(true);
}
</script>

<template>
  <section class="flex flex-col items-center gap-4 py-1">
    <div class="flex w-full items-center justify-between text-xs text-zinc-400">
      <span class="font-medium uppercase tracking-wider">
        {{ store.isTestMode ? 'Loopback Test Active' : 'Live Microphone' }}
      </span>
      <button
        type="button"
        class="rounded-lg border px-2.5 py-1 text-[11px] font-medium transition"
        :class="
          store.pushToTalk
            ? 'border-violet-500/40 bg-violet-500/15 text-violet-200'
            : 'border-white/10 bg-zinc-950 text-zinc-400'
        "
        @click="
          store.pushToTalk = !store.pushToTalk;
          store.setMuted(store.pushToTalk);
        "
      >
        {{ store.pushToTalk ? 'Mode: Push-to-Talk' : 'Mode: Tap-to-Mute' }}
      </button>
    </div>

    <div
      class="inline-flex max-w-full items-center gap-1.5 rounded-full border border-white/8 bg-zinc-950/75 px-3 py-1 text-[11px] text-zinc-300"
    >
      <Mic class="h-3 w-3 shrink-0 text-emerald-400" />
      <span class="truncate">{{ store.selectedDevice?.label || 'Default Microphone' }}</span>
    </div>

    <button
      v-if="store.returnAudioBlocked"
      type="button"
      class="inline-flex items-center gap-1.5 rounded-full border border-amber-400/45 bg-amber-500/20 px-3.5 py-1.5 text-[11px] font-semibold text-amber-100 transition hover:bg-amber-500/30"
      @click="store.resumeReturnAudio()"
    >
      <Volume2 class="h-3.5 w-3.5 text-amber-300" />
      <span>Tap to Enable Return Audio</span>
    </button>
    <div
      v-else-if="store.returnAudioActive"
      class="inline-flex items-center gap-1.5 rounded-full border border-sky-400/30 bg-sky-500/10 px-3 py-1 text-[11px] font-medium text-sky-200"
    >
      <Volume2 class="h-3 w-3 text-sky-400" />
      <span>Return Audio Live</span>
    </div>

    <!-- Giant thumb-friendly Mute / PTT button -->
    <button
      type="button"
      class="relative flex h-36 w-36 touch-none select-none flex-col items-center justify-center rounded-full border-2 transition-transform active:scale-95"
      :class="
        store.muted
          ? 'border-rose-500/50 bg-rose-500/15 text-rose-200 shadow-[0_0_35px_rgba(244,63,94,0.2)]'
          : 'border-emerald-400/60 bg-emerald-500/15 text-emerald-200 shadow-[0_0_40px_rgba(16,185,129,0.25)]'
      "
      @click="onMainTap"
      @contextmenu.prevent
      @pointerdown="onPttDown"
      @pointerup="onPttUp"
      @pointercancel="onPttUp"
      @pointerleave="onPttUp"
    >
      <component :is="store.muted ? MicOff : Mic" class="h-11 w-11" />
      <span class="mt-2 text-xs font-semibold tracking-wide">
        {{
          store.pushToTalk
            ? store.muted
              ? 'HOLD TO TALK'
              : 'TRANSMITTING'
            : store.muted
              ? 'MUTED'
              : 'LIVE'
        }}
      </span>
    </button>

    <canvas ref="vuCanvas" width="320" height="8" class="h-2 w-full rounded-full" />

    <button
      type="button"
      class="inline-flex w-full items-center justify-center gap-2 rounded-2xl border border-rose-500/35 bg-rose-500/15 py-3 text-sm font-semibold text-rose-200 transition hover:bg-rose-500/25"
      @click="store.stopStream()"
    >
      <Square class="h-4 w-4 fill-current" />
      <span>Stop {{ store.isTestMode ? 'Loopback Test' : 'Stream' }}</span>
    </button>
  </section>
</template>
