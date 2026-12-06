<script setup lang="ts">
import { AlertTriangle, Download, RefreshCw, Terminal } from '@lucide/vue';
import { useDesktopStore } from '@/stores/desktopStore';

const store = useDesktopStore();
</script>

<template>
  <section
    v-if="store.state && !store.state.driverStatus.hasVirtualDriver"
    class="rounded-2xl border border-amber-500/35 bg-amber-950/30 p-4"
  >
    <div class="flex flex-wrap items-start justify-between gap-3">
      <div class="flex items-start gap-3">
        <AlertTriangle class="mt-0.5 h-5 w-5 shrink-0 text-amber-400" />
        <div>
          <h2 class="text-sm font-semibold text-amber-200">Virtual Audio Driver Required</h2>
          <p class="mt-0.5 text-xs text-amber-200/80">
            <template v-if="store.isWindows">
              No virtual audio cable (VB-Cable or VoiceMeeter) was detected. Download
              <strong>{{ store.state.driverStatus.recommendedDriverName }}</strong>, extract the ZIP
              and run <code class="text-amber-100">VBCABLE_Setup</code> as Administrator, then click
              Rescan.
            </template>
            <template v-else>
              No virtual audio bus (BlackHole or VB-Cable) was detected. Install BlackHole 2ch so
              Teams, Zoom, or Webex can select AirMic as a microphone.
            </template>
          </p>
        </div>
      </div>

      <div class="flex flex-wrap items-center gap-2">
        <button
          v-if="store.state.driverStatus.autoInstallAvailable"
          type="button"
          :disabled="store.busyAction"
          class="inline-flex items-center gap-1.5 rounded-xl bg-amber-500 px-3 py-1.5 text-xs font-semibold text-zinc-950 transition hover:bg-amber-400 disabled:opacity-50"
          @click="store.installVirtualDriver()"
        >
          <Terminal class="h-3.5 w-3.5" />
          <span>{{ store.state.driverStatus.installButtonLabel || '1-Click Install' }}</span>
        </button>
        <button
          type="button"
          class="inline-flex items-center gap-1.5 rounded-xl border border-amber-400/30 bg-zinc-900 px-3 py-1.5 text-xs font-medium text-amber-200 hover:bg-zinc-800"
          @click="store.openDriverDownload()"
        >
          <Download class="h-3.5 w-3.5" />
          <span>{{ store.state.driverStatus.downloadButtonLabel || 'Download Driver' }}</span>
        </button>
        <button
          type="button"
          class="inline-flex items-center gap-1.5 rounded-xl border border-white/10 bg-zinc-900 px-3 py-1.5 text-xs font-medium text-zinc-200 hover:bg-zinc-800"
          @click="store.rescanDevices()"
        >
          <RefreshCw class="h-3.5 w-3.5" />
          <span>Rescan</span>
        </button>
      </div>
    </div>
  </section>
</template>
