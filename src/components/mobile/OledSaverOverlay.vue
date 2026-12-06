<script setup lang="ts">
import { Mic } from '@lucide/vue';
import { useMobileStore } from '@/stores/mobileStore';

const store = useMobileStore();
</script>

<template>
  <div
    v-if="store.oledOverlayVisible && store.webrtcState === 'connected'"
    class="fixed inset-0 z-50 flex cursor-pointer items-center justify-center bg-black/95 backdrop-blur-md"
    @click.stop.prevent="store.dismissOled()"
  >
    <div class="select-none text-center">
      <Mic class="mx-auto mb-3 h-12 w-12 text-emerald-400/40" />
      <p class="text-base font-medium text-zinc-400/50">AirMic-Sink Active</p>
      <p class="mt-1 text-xs text-zinc-600">Tap anywhere to wake screen</p>
    </div>
  </div>
</template>
