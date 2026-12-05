<script setup lang="ts">
import { onMounted } from 'vue';
import { AlertCircle, Mic } from '@lucide/vue';
import ConnectionForm from '@/components/mobile/ConnectionForm.vue';
import MicControlHero from '@/components/mobile/MicControlHero.vue';
import OledSaverOverlay from '@/components/mobile/OledSaverOverlay.vue';
import TelemetryStrip from '@/components/mobile/TelemetryStrip.vue';
import { useMobileStore } from '@/stores/mobileStore';

const store = useMobileStore();

onMounted(() => {
  void store.init();
});
</script>

<template>
  <main class="mx-auto flex min-h-dvh max-w-md flex-col justify-between gap-4 px-4 py-6">
    <div class="space-y-4">
      <!-- Header -->
      <header class="flex items-center justify-between">
        <div class="flex items-center gap-2.5">
          <div
            class="flex h-10 w-10 items-center justify-center rounded-2xl bg-gradient-to-br from-violet-500/30 to-blue-500/20 ring-1 ring-violet-400/30"
          >
            <Mic class="h-5 w-5 text-violet-300" />
          </div>
          <div>
            <h1 class="text-base font-bold tracking-tight text-zinc-100">AirMic-Sink</h1>
            <p class="text-[11px] text-zinc-400">Ultra-Low-Latency WebRTC Mic</p>
          </div>
        </div>
        <span
          class="rounded-full border px-2.5 py-1 text-[11px] font-medium capitalize"
          :class="
            store.signalingState === 'connected'
              ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-300'
              : store.signalingState === 'connecting'
                ? 'border-amber-500/30 bg-amber-500/10 text-amber-300'
                : 'border-white/10 bg-zinc-900 text-zinc-400'
          "
        >
          {{ store.signalingState }}
        </span>
      </header>

      <div
        v-if="store.errorMsg"
        class="flex items-start gap-2 rounded-2xl border border-rose-500/40 bg-rose-950/50 p-3 text-xs text-rose-200"
      >
        <AlertCircle class="mt-0.5 h-4 w-4 shrink-0 text-rose-400" />
        <span>{{ store.errorMsg }}</span>
      </div>

      <MicControlHero v-if="store.isStreaming" />
      <ConnectionForm />
      <TelemetryStrip />
    </div>

    <footer class="text-center text-[11px] text-zinc-600">
      Wake Lock: {{ store.wakeLockActive ? 'Active' : 'Inactive' }} ·
      {{ store.isMobileDevice ? 'Mobile' : 'Desktop Browser' }}
    </footer>

    <OledSaverOverlay />
  </main>
</template>
