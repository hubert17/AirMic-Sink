<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { ChevronDown, ExternalLink, Info, Shield } from '@lucide/vue';
import { useDesktopStore } from '@/stores/desktopStore';
import type { TurnConfig } from '@/types/airmic';

const store = useDesktopStore();
const turnStatusLabel = computed(() => {
  const turn = store.state?.config.turn;
  if (!turn?.enabled) return 'Optional — Free STUN Active';
  if (turn.provider?.provider === 'cloudflareRealtime') return 'Cloudflare TURN Active';
  if (turn.provider?.provider === 'custom') return 'Custom TURN Active';
  return 'TURN Enabled';
});
const expanded = ref(false);
const enabled = ref(false);
const mode = ref<'cloudflareRealtime' | 'custom'>('cloudflareRealtime');
const cfKeyId = ref('');
const customUrls = ref('turn:turn.yourdomain.com:443?transport=tcp');
const customUser = ref('');
const secretInput = ref('');
const savedNotice = ref(false);

watch(
  () => store.state?.config.turn,
  (t) => {
    if (!t) return;
    enabled.value = t.enabled;
    if (t.provider?.provider === 'cloudflareRealtime') {
      mode.value = 'cloudflareRealtime';
      cfKeyId.value = t.provider.keyId;
    } else if (t.provider?.provider === 'custom') {
      mode.value = 'custom';
      customUrls.value = t.provider.urls.join(', ');
      customUser.value = t.provider.username;
    }
  },
  { immediate: true },
);

async function saveTurn() {
  const turn: TurnConfig = {
    enabled: enabled.value,
    provider:
      mode.value === 'cloudflareRealtime'
        ? { provider: 'cloudflareRealtime', keyId: cfKeyId.value.trim() }
        : {
            provider: 'custom',
            urls: customUrls.value
              .split(',')
              .map((s) => s.trim())
              .filter(Boolean),
            username: customUser.value.trim(),
          },
  };
  const ok = await store.setTurnSettings(
    turn,
    secretInput.value.trim() ? secretInput.value : undefined,
  );
  if (ok) {
    secretInput.value = '';
    savedNotice.value = true;
    window.setTimeout(() => {
      savedNotice.value = false;
    }, 1800);
  }
}
</script>

<template>
  <section class="rounded-2xl border border-white/8 bg-zinc-900/75">
    <button
      type="button"
      class="flex w-full items-center justify-between px-5 py-3.5 text-left"
      @click="expanded = !expanded"
    >
      <div class="flex items-center gap-2">
        <Shield class="h-4 w-4 text-sky-400" />
        <span class="text-sm font-semibold text-zinc-100">
          TURN Traversal Fallback ({{ turnStatusLabel }})
        </span>
      </div>
      <ChevronDown
        class="h-4 w-4 text-zinc-400 transition-transform"
        :class="expanded ? 'rotate-180' : ''"
      />
    </button>

    <div v-if="expanded" class="space-y-4 border-t border-white/8 px-5 py-4">
      <p class="text-xs text-zinc-400">
        Direct P2P UDP via STUN works on most remote networks with zero relay. Enable Cloudflare
        Realtime TURN (1,000 GB/month free) for reliable fallback on same-Wi-Fi routers without
        NAT loopback or strict hotel and corporate firewalls.
      </p>

      <div class="flex items-center gap-1.5">
        <label class="flex items-center gap-2 text-xs font-medium text-zinc-200">
          <input v-model="enabled" type="checkbox" class="h-4 w-4 rounded" />
          <span>Enable TURN Relay Fallback</span>
        </label>
        <button
          type="button"
          popovertarget="cf-turn-guide-popover"
          aria-label="How to get Cloudflare TURN credentials"
          title="How to get Cloudflare TURN credentials"
          class="inline-flex h-5 w-5 items-center justify-center rounded-full text-zinc-400 transition hover:bg-white/10 hover:text-zinc-100 focus-visible:outline-2 focus-visible:outline-violet-400"
        >
          <Info class="h-3.5 w-3.5" />
        </button>
      </div>

      <div
        id="cf-turn-guide-popover"
        popover="auto"
        class="airmic-anchored-popover w-80 max-w-[calc(100vw-2rem)] rounded-xl border border-white/12 bg-zinc-900 p-3.5 text-xs leading-relaxed text-zinc-300 shadow-2xl"
      >
        <div class="font-semibold text-zinc-100">Cloudflare Realtime TURN Setup</div>
        <ol class="mt-2 list-decimal space-y-1.5 pl-4 text-zinc-300">
          <li>Open the Cloudflare Dashboard and select your account.</li>
          <li>
            Go to <strong class="text-zinc-100">Build → Realtime → TURN Server</strong> (activate
            Realtime billing once if prompted — includes
            <strong class="text-zinc-100">1,000 GB/month free</strong>).
          </li>
          <li>
            Click <strong class="text-zinc-100">Create</strong>, name your TURN Server app (e.g.
            <code class="rounded bg-zinc-800 px-1 py-0.5 font-mono text-[11px] text-zinc-200">AirMic</code>),
            and confirm.
          </li>
          <li>
            Copy <strong class="text-zinc-100">TURN Token ID</strong> and
            <strong class="text-zinc-100">API Token</strong> into the fields below and click
            <strong class="text-zinc-100">Save TURN Config</strong>.
          </li>
        </ol>
        <p class="mt-2.5 rounded-lg border border-amber-500/25 bg-amber-500/10 px-2.5 py-2 text-[11px] text-amber-200/90">
          Cloudflare only shows the <strong>API Token</strong> once at creation. If lost, delete
          the TURN Server app and create a new one.
        </p>
        <button
          type="button"
          class="mt-3 inline-flex w-full items-center justify-center gap-1.5 rounded-lg border border-white/12 bg-zinc-800 px-3 py-1.5 text-xs font-medium text-zinc-100 transition hover:bg-zinc-700"
          @click="store.openCloudflareTurnDashboard()"
        >
          <span>Open Cloudflare Dashboard</span>
          <ExternalLink class="h-3.5 w-3.5" />
        </button>
      </div>

      <div v-if="enabled" class="space-y-3">
        <div class="flex gap-2">
          <button
            type="button"
            class="rounded-lg border px-3 py-1.5 text-xs font-medium"
            :class="
              mode === 'cloudflareRealtime'
                ? 'border-violet-500/40 bg-violet-500/15 text-violet-200'
                : 'border-white/10 bg-zinc-950 text-zinc-400'
            "
            @click="mode = 'cloudflareRealtime'"
          >
            Cloudflare Realtime TURN
          </button>
          <button
            type="button"
            class="rounded-lg border px-3 py-1.5 text-xs font-medium"
            :class="
              mode === 'custom'
                ? 'border-violet-500/40 bg-violet-500/15 text-violet-200'
                : 'border-white/10 bg-zinc-950 text-zinc-400'
            "
            @click="mode = 'custom'"
          >
            Custom Coturn
          </button>
        </div>

        <div v-if="mode === 'cloudflareRealtime'" class="grid gap-3 sm:grid-cols-2">
          <label class="block">
            <span class="text-xs text-zinc-400">TURN Token ID</span>
            <input
              v-model="cfKeyId"
              type="text"
              placeholder="Cloudflare TURN Token ID"
              class="mt-1 w-full rounded-xl border border-white/10 bg-zinc-950 px-3 py-2 font-mono text-xs text-zinc-100 outline-none focus:border-violet-500"
            />
          </label>
          <label class="block">
            <span class="text-xs text-zinc-400">
              API Token {{ store.state?.hasTurnSecret ? '(saved)' : '' }}
            </span>
            <input
              v-model="secretInput"
              type="password"
              :placeholder="store.state?.hasTurnSecret ? '•••••••• (unchanged)' : 'Cloudflare API Token'"
              class="mt-1 w-full rounded-xl border border-white/10 bg-zinc-950 px-3 py-2 font-mono text-xs text-zinc-100 outline-none focus:border-violet-500"
            />
          </label>
        </div>

        <div v-else class="grid gap-3 sm:grid-cols-3">
          <label class="block sm:col-span-2">
            <span class="text-xs text-zinc-400">TURN URLs (comma-separated)</span>
            <input
              v-model="customUrls"
              type="text"
              class="mt-1 w-full rounded-xl border border-white/10 bg-zinc-950 px-3 py-2 font-mono text-xs text-zinc-100 outline-none focus:border-violet-500"
            />
          </label>
          <label class="block">
            <span class="text-xs text-zinc-400">Username</span>
            <input
              v-model="customUser"
              type="text"
              class="mt-1 w-full rounded-xl border border-white/10 bg-zinc-950 px-3 py-2 font-mono text-xs text-zinc-100 outline-none focus:border-violet-500"
            />
          </label>
          <label class="block sm:col-span-3">
            <span class="text-xs text-zinc-400">Credential</span>
            <input
              v-model="secretInput"
              type="password"
              :placeholder="store.state?.hasTurnSecret ? '•••••••• (unchanged)' : 'TURN credential'"
              class="mt-1 w-full rounded-xl border border-white/10 bg-zinc-950 px-3 py-2 font-mono text-xs text-zinc-100 outline-none focus:border-violet-500"
            />
          </label>
        </div>
      </div>

      <div class="flex items-center justify-end gap-3">
        <span v-if="savedNotice" class="text-xs text-emerald-400">Saved</span>
        <button
          type="button"
          class="rounded-xl bg-zinc-800 px-4 py-1.5 text-xs font-semibold text-zinc-100 hover:bg-zinc-700"
          @click="saveTurn()"
        >
          Save TURN Config
        </button>
      </div>
    </div>
  </section>
</template>
