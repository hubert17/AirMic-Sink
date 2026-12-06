<script setup lang="ts">
import { onBeforeUnmount, onMounted } from 'vue';
import { AlertCircle } from '@lucide/vue';
import ConnectionForm from '@/components/mobile/ConnectionForm.vue';
import MicControlHero from '@/components/mobile/MicControlHero.vue';
import OledSaverOverlay from '@/components/mobile/OledSaverOverlay.vue';
import TelemetryStrip from '@/components/mobile/TelemetryStrip.vue';
import { useMobileStore } from '@/stores/mobileStore';

const store = useMobileStore();
const appVersion = typeof __APP_VERSION__ !== 'undefined' ? __APP_VERSION__ : '2.1.0';

const onPageHide = () => {
  store.dispose();
};

onMounted(() => {
  void store.init();
  window.addEventListener('pagehide', onPageHide);
});

onBeforeUnmount(() => {
  window.removeEventListener('pagehide', onPageHide);
  store.dispose();
});
</script>

<template>
  <main
    class="mx-auto flex min-h-dvh max-w-md flex-col px-4 pt-6 pb-[max(1.5rem,env(safe-area-inset-bottom))]"
  >
    <!-- Top Section: Header & Errors -->
    <div class="shrink-0 space-y-3 border-b border-white/8 pb-4">
      <header class="flex items-center justify-between">
        <div class="flex items-center gap-2.5">
          <img
            src="/airmic-icon.png"
            alt="AirMic"
            class="h-10 w-10 rounded-2xl ring-1 ring-white/15"
          />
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
    </div>

    <!-- Middle Section: Centered Setup Form or Live Mic Console -->
    <div class="flex flex-1 flex-col justify-center py-5">
      <MicControlHero v-if="store.isStreaming" />
      <ConnectionForm v-else />
    </div>

    <!-- Bottom Section: Sticky Telemetry & Attribution Footer -->
    <div class="mt-auto shrink-0 space-y-3.5 border-t border-white/8 pt-4">
      <TelemetryStrip />
      <footer class="space-y-0.5 text-center">
        <p class="text-[11px] font-medium text-zinc-500">AirMic-Sink v{{ appVersion }} by Gabs</p>
        <p class="text-[11px] text-zinc-600">
          Device: {{ store.isMobileDevice ? 'Mobile' : 'Desktop' }} | Wake Lock:
          {{ store.wakeLockActive ? 'Active' : 'Inactive' }}
        </p>
      </footer>
    </div>

    <OledSaverOverlay />
  </main>
</template>
