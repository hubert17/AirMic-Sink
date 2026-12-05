<script setup lang="ts">
import { onBeforeUnmount, onMounted } from 'vue';
import { AlertCircle } from '@lucide/vue';
import AudioRoutingCard from '@/components/desktop/AudioRoutingCard.vue';
import DriverSetupBanner from '@/components/desktop/DriverSetupBanner.vue';
import LogsDrawer from '@/components/desktop/LogsDrawer.vue';
import ServerPairingModal from '@/components/desktop/ServerPairingModal.vue';
import TopBar from '@/components/desktop/TopBar.vue';
import TurnSettingsCard from '@/components/desktop/TurnSettingsCard.vue';
import VoiceDspCard from '@/components/desktop/VoiceDspCard.vue';
import { useDesktopStore } from '@/stores/desktopStore';

const store = useDesktopStore();

onMounted(() => {
  void store.init();
});

onBeforeUnmount(() => {
  store.dispose();
});
</script>

<template>
  <main class="mx-auto flex min-h-dvh max-w-5xl flex-col gap-4 p-4 sm:p-5">
    <TopBar />

    <div
      v-if="store.errorMsg"
      class="flex items-center gap-2 rounded-xl border border-rose-500/40 bg-rose-950/50 px-4 py-2.5 text-xs text-rose-200"
    >
      <AlertCircle class="h-4 w-4 shrink-0 text-rose-400" />
      <span>{{ store.errorMsg }}</span>
    </div>

    <DriverSetupBanner />
    <AudioRoutingCard />
    <VoiceDspCard />
    <TurnSettingsCard />
    <LogsDrawer />
    <ServerPairingModal />
  </main>
</template>
