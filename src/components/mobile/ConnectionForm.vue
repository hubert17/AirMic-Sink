<script setup lang="ts">
import { ref } from 'vue';
import { AlertTriangle, Lock, Mic, Play, Radio, RefreshCw, X } from '@lucide/vue';
import { formatPasscodeInput } from '@/composables/useWebRtcClient';
import { useMobileStore } from '@/stores/mobileStore';
import type { AudioPreset } from '@/types/airmic';

const store = useMobileStore();
const passcodeInputRef = ref<HTMLInputElement | null>(null);

function onPasscodeInput(ev: Event) {
  const el = ev.target as HTMLInputElement;
  const formatted = formatPasscodeInput(store.passcode, el.value);
  store.passcode = formatted;
  if (el.value !== formatted) {
    el.value = formatted;
  }
}

function onClearPasscode() {
  store.clearPasscode();
  passcodeInputRef.value?.focus();
}

const PRESETS: Array<{ id: AudioPreset; title: string; subtitle: string }> = [
  { id: 'studioVoice', title: 'Studio Voice', subtitle: '48 kbps · 20 ms · FEC' },
  { id: 'ultraLowLan', title: 'Ultra-Low', subtitle: '48 kbps · 10 ms best-effort' },
  { id: 'travelResilient', title: 'Travel', subtitle: '24 kbps · OSCE · High-loss' },
  { id: 'musicHiFi', title: 'Music Hi-Fi', subtitle: '128 kbps Stereo · Raw' },
];
</script>

<template>
  <section class="space-y-4 py-1">
    <!-- Passcode -->
    <label class="block">
      <span class="flex items-center gap-1.5 text-xs font-medium text-zinc-300">
        <Lock class="h-3.5 w-3.5 text-violet-400" />
        <span>Stream Passcode</span>
      </span>
      <div class="relative mt-1.5">
        <input
          ref="passcodeInputRef"
          :value="store.passcode"
          type="text"
          autocomplete="off"
          autocapitalize="characters"
          autocorrect="off"
          spellcheck="false"
          maxlength="9"
          placeholder="XXXX-XXXX"
          :disabled="store.isStreaming"
          class="w-full rounded-xl border border-white/10 bg-zinc-950 py-2.5 pl-3.5 pr-10 font-mono text-sm tracking-wider text-zinc-100 placeholder:text-zinc-600 outline-none focus:border-violet-500 disabled:opacity-50"
          @input="onPasscodeInput"
        />
        <button
          v-if="store.passcode.length > 0 && !store.isStreaming"
          type="button"
          aria-label="Clear passcode"
          title="Clear passcode"
          class="absolute inset-y-0 right-1.5 my-auto inline-flex h-8 w-8 items-center justify-center rounded-lg text-zinc-400 transition hover:bg-white/10 hover:text-zinc-100 focus-visible:outline-2 focus-visible:outline-violet-400"
          @click="onClearPasscode"
        >
          <X class="h-4 w-4" />
        </button>
      </div>
    </label>

    <!-- Microphone Device Picker -->
    <div>
      <div class="flex items-center justify-between">
        <span class="flex items-center gap-1.5 text-xs font-medium text-zinc-300">
          <Mic class="h-3.5 w-3.5 text-emerald-400" />
          <span>Microphone Input</span>
        </span>
        <button
          type="button"
          class="inline-flex items-center gap-1 text-[11px] text-zinc-400 hover:text-zinc-200"
          @click="store.loadDevices(true)"
        >
          <RefreshCw class="h-3 w-3" />
          <span>Refresh</span>
        </button>
      </div>
      <select
        :value="store.selectedDeviceId"
        class="mt-1.5 w-full rounded-xl border border-white/10 bg-zinc-950 px-3 py-2.5 text-xs text-zinc-100 outline-none focus:border-violet-500"
        @change="store.changeDevice(($event.target as HTMLSelectElement).value)"
      >
        <option v-if="store.devices.length === 0" value="">Default Microphone</option>
        <option v-for="d in store.devices" :key="d.deviceId" :value="d.deviceId">
          {{ d.label }}
        </option>
      </select>

      <div
        v-if="store.selectedDevice?.isBluetoothSuspect"
        class="mt-2 flex items-start gap-2 rounded-xl border border-amber-500/30 bg-amber-950/30 p-2.5 text-[11px] text-amber-200"
      >
        <AlertTriangle class="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-400" />
        <span>
          Bluetooth hands-free mics force 16 kHz narrowband audio and add ~80–120 ms delay. Use your
          phone&apos;s built-in or wired mic for best voice quality.
        </span>
      </div>
    </div>

    <!-- Audio Quality Preset -->
    <div v-if="!store.isStreaming" class="space-y-2">
      <span class="block text-xs font-medium text-zinc-300">Audio Mode</span>
      <div class="grid grid-cols-2 gap-2">
        <button
          v-for="p in PRESETS"
          :key="p.id"
          type="button"
          class="rounded-xl border px-3 py-2 text-left transition"
          :class="
            store.preset === p.id
              ? 'border-violet-500/50 bg-violet-500/15 text-zinc-100'
              : 'border-white/8 bg-zinc-950/60 text-zinc-400 hover:bg-zinc-950'
          "
          @click="store.setPreset(p.id)"
        >
          <div class="text-xs font-semibold">{{ p.title }}</div>
          <div class="text-[10px] text-zinc-500">{{ p.subtitle }}</div>
        </button>
      </div>
    </div>

    <!-- Action Buttons -->
    <div v-if="!store.isStreaming" class="grid grid-cols-[1fr_auto] gap-2 pt-1">
      <button
        type="button"
        class="inline-flex items-center justify-center gap-2 rounded-2xl bg-gradient-to-r from-violet-600 to-blue-600 py-3.5 text-sm font-semibold text-white shadow-lg shadow-violet-950/50 transition hover:brightness-110 active:scale-[0.99]"
        @click="store.startStream(false)"
      >
        <Play class="h-4 w-4 fill-current" />
        <span>Start Audio Stream</span>
      </button>
      <button
        type="button"
        title="Test Loopback"
        class="inline-flex items-center justify-center gap-1.5 rounded-2xl border border-white/10 bg-zinc-800 px-3.5 text-xs font-medium text-zinc-200 hover:bg-zinc-700"
        @click="store.startStream(true)"
      >
        <Radio class="h-4 w-4 text-sky-400" />
        <span>Test</span>
      </button>
    </div>
  </section>
</template>
