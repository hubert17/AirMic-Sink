<script setup lang="ts">
import { isTauriRuntime } from '@/composables/usePlatform';
import DesktopConsole from '@/views/DesktopConsole.vue';
import MobileClient from '@/views/MobileClient.vue';

const isDesktop = isTauriRuntime();
</script>

<template>
  <DesktopConsole v-if="isDesktop" />
  <MobileClient v-else />
</template>
