<script setup lang="ts">
import { computed, ref } from 'vue';
import { AlertTriangle, Activity, Mic, MicOff, RefreshCw, Volume2, Waves } from '@lucide/vue';
import { useAudioMeter } from '@/composables/useAudioMeter';
import { useDesktopStore } from '@/stores/desktopStore';

const store = useDesktopStore();
const inMeterCanvas = ref<HTMLCanvasElement | null>(null);
const outMeterCanvas = ref<HTMLCanvasElement | null>(null);

const incomingVu = computed(() => store.telemetry.incomingVu);
const outgoingVu = computed(() => store.telemetry.outgoingVu);

useAudioMeter(inMeterCanvas, incomingVu, '#10b981');
useAudioMeter(outMeterCanvas, outgoingVu, '#38bdf8');

const outputDevices = computed(() =>
  (store.state?.virtualDevices ?? []).filter((d) => d.outputChannels > 0),
);

const inputDevices = computed(() => {
  const outUid = store.state?.config.outputSinkUid;
  const outDev = outputDevices.value.find((d) => d.uid === outUid);
  const outName = outDev?.name.toLowerCase();
  return (store.state?.virtualDevices ?? []).filter(
    (d) =>
      d.inputChannels > 0 &&
      d.uid !== outUid &&
      (!outDev?.isDefaultOutput || d.uid !== 'wasapi:default-render-loopback') &&
      (!outName || d.name.trim().toLowerCase() !== outName.trim()),
  );
});

const selectedOutName = computed(
  () => outputDevices.value.find((d) => d.uid === store.state?.config.outputSinkUid)?.name ?? '—',
);

const pairedMicName = computed(() => {
  const name = selectedOutName.value;
  if (!store.isWindows || name === '—') return name;
  const rules: Array<[string, string]> = [
    ['cable-a input', 'CABLE-A Output'],
    ['cable-b input', 'CABLE-B Output'],
    ['cable-c input', 'CABLE-C Output'],
    ['cable-d input', 'CABLE-D Output'],
    ['hi-fi cable input', 'Hi-Fi Cable Output'],
    ['cable input', 'CABLE Output'],
    ['voicemeeter aux input', 'VoiceMeeter Aux Output'],
    ['voicemeeter vaio3 input', 'VoiceMeeter VAIO3 Output'],
    ['voicemeeter input', 'VoiceMeeter Output'],
  ];
  const lower = name.trim().toLowerCase();
  for (const [pat, repl] of rules) {
    if (lower.startsWith(pat)) {
      return `${repl}${name.trim().slice(pat.length)}`;
    }
  }
  return name;
});

const muteShortcutLabel = computed(() => {
  const raw = store.state?.config.globalMuteShortcut;
  if (!raw) return store.isWindows ? 'Ctrl+Alt+M' : '⌘⇧M';
  if (!store.isWindows) {
    return raw
      .replace(/CommandOrControl\+/gi, '⌘')
      .replace(/Shift\+/gi, '⇧')
      .replace(/Alt\+/gi, '⌥')
      .replace(/Control\+/gi, '⌃');
  }
  return raw.replace(/CommandOrControl\+/gi, 'Ctrl+');
});

const selectedInName = computed(
  () => inputDevices.value.find((d) => d.uid === store.state?.config.inputCaptureUid)?.name ?? null,
);

const isLoopbackCaptureSelected = computed(() => {
  const uid = store.state?.config.inputCaptureUid;
  return Boolean(
    store.isWindows &&
      uid &&
      (uid === 'wasapi:default-render-loopback' ||
        (selectedInName.value?.includes('[Loopback') ?? false)),
  );
});

function onOutputChange(ev: Event) {
  const uid = (ev.target as HTMLSelectElement).value || null;
  void store.setRouting(uid, store.state?.config.inputCaptureUid ?? null);
}

function onInputChange(ev: Event) {
  const uid = (ev.target as HTMLSelectElement).value || null;
  void store.setRouting(store.state?.config.outputSinkUid ?? null, uid);
}
</script>

<template>
  <section class="rounded-2xl border border-white/8 bg-zinc-900/75 p-5">
    <div class="flex items-center justify-between gap-2">
      <div class="flex items-center gap-2">
        <Waves class="h-4 w-4 text-emerald-400" />
        <h2 class="text-sm font-semibold text-zinc-100">Virtual Audio Routing &amp; Levels</h2>
      </div>
      <div class="flex items-center gap-2">
        <button
          type="button"
          class="inline-flex items-center gap-1 rounded-lg border border-white/10 bg-zinc-800/80 px-2.5 py-1 text-xs text-zinc-300 hover:bg-zinc-800"
          @click="store.rescanDevices()"
        >
          <RefreshCw class="h-3 w-3" />
          <span>Rescan</span>
        </button>
        <button
          type="button"
          :disabled="!store.state?.config.outputSinkUid"
          class="inline-flex items-center gap-1 rounded-lg border px-2.5 py-1 text-xs font-medium transition disabled:opacity-40"
          :class="
            store.state?.testToneActive
              ? 'border-amber-500/40 bg-amber-500/15 text-amber-200'
              : 'border-white/10 bg-zinc-800/80 text-zinc-300 hover:bg-zinc-800'
          "
          @click="store.toggle440HzTest()"
        >
          <Activity class="h-3 w-3" />
          <span>{{ store.state?.testToneActive ? 'Stop 440 Hz' : '440 Hz Sink Test' }}</span>
        </button>
      </div>
    </div>

    <div class="mt-4 grid gap-4 md:grid-cols-2">
      <!-- Virtual Mic Output -->
      <div class="space-y-2 rounded-xl border border-white/8 bg-zinc-950/60 p-3.5">
        <label class="block text-xs font-medium text-zinc-300">
          Virtual Mic Sink (Mobile Mic → {{ store.isWindows ? 'PC' : 'Mac' }})
          <select
            :value="store.state?.config.outputSinkUid ?? ''"
            class="mt-1.5 w-full rounded-lg border border-white/10 bg-zinc-900 px-2.5 py-2 text-xs text-zinc-100 outline-none focus:border-violet-500"
            @change="onOutputChange"
          >
            <option v-if="outputDevices.length === 0" value="">No virtual sink found</option>
            <option v-for="d in outputDevices" :key="d.uid" :value="d.uid">
              {{ d.name }} · {{ Math.round(d.sampleRate / 1000) }} kHz
            </option>
          </select>
        </label>
        <p class="text-[11px] text-zinc-500">
          In Teams / Zoom, select <span class="text-zinc-300">{{ pairedMicName }}</span> as
          Microphone.
        </p>
        <canvas ref="inMeterCanvas" width="320" height="8" class="h-2 w-full rounded-full" />
      </div>

      <!-- Optional Return Audio Capture -->
      <div class="space-y-2 rounded-xl border border-white/8 bg-zinc-950/60 p-3.5">
        <label class="block text-xs font-medium text-zinc-300">
          Return Audio Capture (Meeting → Phone)
          <select
            :value="store.state?.config.inputCaptureUid ?? ''"
            class="mt-1.5 w-full rounded-lg border border-white/10 bg-zinc-900 px-2.5 py-2 text-xs text-zinc-100 outline-none focus:border-violet-500"
            @change="onInputChange"
          >
            <option value="">
              None (RecvOnly — normal {{ store.isWindows ? 'PC' : 'Mac' }} speakers)
            </option>
            <option v-for="d in inputDevices" :key="d.uid" :value="d.uid">
              {{ d.name }} · {{ Math.round(d.sampleRate / 1000) }} kHz
            </option>
          </select>
        </label>
        <p class="text-[11px] text-zinc-500">
          <template v-if="selectedInName">
            <template v-if="isLoopbackCaptureSelected">
              Capturing live speaker audio via driverless WASAPI Loopback (no extra virtual cable
              needed).
            </template>
            <template v-else>
              In Teams / Zoom, select <span class="text-zinc-300">{{ selectedInName }}</span> as
              Speaker.
            </template>
          </template>
          <template v-else-if="store.isWindows">
            Optional: pick <strong>Default System Output (WASAPI Loopback)</strong> to hear meeting
            audio on your phone with zero extra cables.
          </template>
          <template v-else>
            Optional: select a second virtual bus (e.g. VB-Cable or BlackHole 16ch) to hear
            meeting audio on your phone.
          </template>
        </p>
        <canvas ref="outMeterCanvas" width="320" height="8" class="h-2 w-full rounded-full" />
        <div
          v-if="
            store.isMac &&
            store.state?.config.inputCaptureUid &&
            store.state.micPermission !== 'authorized'
          "
          class="flex flex-col gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 p-2.5 text-[11px] text-amber-100"
        >
          <div class="flex items-start gap-2">
            <AlertTriangle class="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-400" />
            <p class="leading-snug">
              macOS Microphone access is required to capture audio from virtual buses like
              <strong>{{ selectedInName || 'VB-Cable' }}</strong> (otherwise macOS sends silence).
            </p>
          </div>
          <div class="flex flex-wrap items-center gap-2 pl-5">
            <button
              v-if="store.state.micPermission === 'notDetermined'"
              type="button"
              class="rounded-md border border-amber-400/40 bg-amber-500/20 px-2.5 py-1 text-[11px] font-medium text-amber-100 transition hover:bg-amber-500/30"
              @click="store.requestMicPermission()"
            >
              Grant Microphone Access
            </button>
            <template v-else>
              <button
                type="button"
                class="rounded-md border border-amber-400/40 bg-amber-500/20 px-2.5 py-1 text-[11px] font-medium text-amber-100 transition hover:bg-amber-500/30"
                @click="store.openMicPrivacySettings()"
              >
                Open Privacy Settings
              </button>
              <button
                type="button"
                class="rounded-md border border-white/15 bg-zinc-900/70 px-2.5 py-1 text-[11px] font-medium text-zinc-200 transition hover:bg-zinc-800"
                @click="store.refreshState()"
              >
                Recheck
              </button>
            </template>
          </div>
        </div>
      </div>
    </div>

    <!-- Gain & Mute Controls -->
    <div class="mt-4 flex flex-wrap items-center justify-between gap-4 rounded-xl border border-white/8 bg-zinc-950/50 px-4 py-3">
      <div class="flex min-w-[220px] flex-1 items-center gap-3">
        <Volume2 class="h-4 w-4 text-zinc-400" />
        <span class="text-xs text-zinc-300">Gain</span>
        <input
          type="range"
          min="0"
          max="150"
          step="1"
          :value="store.state?.config.outputGainPct ?? 100"
          class="flex-1 cursor-pointer"
          @input="store.setOutputGain(Number(($event.target as HTMLInputElement).value), false)"
          @change="store.setOutputGain(Number(($event.target as HTMLInputElement).value), true)"
        />
        <span class="w-11 text-right font-mono text-xs tabular-nums text-zinc-200">
          {{ Math.round(store.state?.config.outputGainPct ?? 100) }}%
        </span>
      </div>

      <button
        type="button"
        class="inline-flex items-center gap-2 rounded-xl border px-3.5 py-2 text-xs font-semibold transition"
        :class="
          store.state?.muted
            ? 'border-rose-500/40 bg-rose-500/20 text-rose-200 hover:bg-rose-500/30'
            : 'border-white/10 bg-zinc-800 text-zinc-200 hover:bg-zinc-700'
        "
        @click="store.setMute(!store.state?.muted)"
      >
        <component :is="store.state?.muted ? MicOff : Mic" class="h-3.5 w-3.5" />
        <span>{{ store.state?.muted ? 'Unmute Mic' : 'Mute Mic' }}</span>
        <kbd class="rounded bg-zinc-950/80 px-1.5 py-0.5 font-mono text-[10px] text-zinc-400">
          {{ muteShortcutLabel }}
        </kbd>
      </button>
    </div>
  </section>
</template>
