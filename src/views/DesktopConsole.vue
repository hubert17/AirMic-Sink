<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted } from 'vue';
import { AlertCircle } from '@lucide/vue';
import AudioRoutingCard from '@/components/desktop/AudioRoutingCard.vue';
import DriverSetupBanner from '@/components/desktop/DriverSetupBanner.vue';
import LogsDrawer from '@/components/desktop/LogsDrawer.vue';
import ServerPairingModal from '@/components/desktop/ServerPairingModal.vue';
import TopBar from '@/components/desktop/TopBar.vue';
import TunnelUrlBanner from '@/components/desktop/TunnelUrlBanner.vue';
import TurnSettingsCard from '@/components/desktop/TurnSettingsCard.vue';
import VoiceDspCard from '@/components/desktop/VoiceDspCard.vue';
import { useDesktopStore } from '@/stores/desktopStore';

const store = useDesktopStore();
const activeError = computed(() => store.errorMsg || store.state?.serverError || null);

function onTitlebarMouseDown(ev: MouseEvent) {
  if (ev.detail === 2) {
    ev.preventDefault();
    void store.toggleMaximizeHeight();
  } else if (ev.detail === 1) {
    void store.startWindowDrag();
  }
}

onMounted(() => {
  void store.init();
});

onBeforeUnmount(() => {
  store.dispose();
});
</script>

<template>
  <div class="flex h-dvh flex-col overflow-y-auto">
    <!-- Custom Overlay titlebar strip on macOS: double-click maximizes height only without changing width -->
    <div
      v-if="store.isMac"
      class="sticky top-0 z-30 flex h-9 shrink-0 select-none items-center justify-center border-b border-white/6 bg-zinc-950/90 pl-20 pr-4 backdrop-blur-md"
      @mousedown.left="onTitlebarMouseDown"
    >
      <span class="pointer-events-none text-xs font-medium tracking-wide text-zinc-400">
        AirMic-Sink
      </span>
    </div>

    <main class="mx-auto flex w-full max-w-5xl flex-1 flex-col gap-4 px-4 pb-5 pt-3 sm:px-5">
      <div class="flex shrink-0 flex-col gap-4">
        <TopBar />

        <div
          v-if="activeError"
          class="flex items-center gap-2 rounded-xl border border-rose-500/40 bg-rose-950/50 px-4 py-2.5 text-xs text-rose-200"
        >
          <AlertCircle class="h-4 w-4 shrink-0 text-rose-400" />
          <span>{{ activeError }}</span>
        </div>

        <TunnelUrlBanner />
        <DriverSetupBanner />
        <AudioRoutingCard />
        <VoiceDspCard />
        <TurnSettingsCard />
      </div>

      <LogsDrawer />
      <ServerPairingModal />
    </main>
  </div>
</template>
