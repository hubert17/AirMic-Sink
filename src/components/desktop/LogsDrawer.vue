<script setup lang="ts">
import { computed, ref } from 'vue';
import { ChevronDown, FolderOpen, Terminal, Trash2 } from '@lucide/vue';
import { useDesktopStore } from '@/stores/desktopStore';

const store = useDesktopStore();
const expanded = ref(false);
const filter = ref<'all' | 'info' | 'warn' | 'error' | 'debug'>('all');

function toggleExpanded() {
  expanded.value = !expanded.value;
  store.logsDrawerExpanded = expanded.value;
  if (expanded.value) {
    void store.refreshLogs();
  }
}

const filteredLogs = computed(() => {
  if (filter.value === 'all') return store.logs;
  return store.logs.filter((l) => l.level === filter.value);
});
</script>

<template>
  <section
    class="rounded-2xl border border-white/8 bg-zinc-900/75"
    :class="expanded ? 'flex min-h-56 flex-1 flex-col overflow-hidden' : 'shrink-0'"
  >
    <div class="flex shrink-0 items-center justify-between px-5 py-3">
      <button
        type="button"
        class="flex items-center gap-2 text-left"
        @click="toggleExpanded"
      >
        <Terminal class="h-4 w-4 text-zinc-400" />
        <span class="text-sm font-semibold text-zinc-100">Live Engine Logs</span>
        <span class="rounded-md bg-zinc-800 px-1.5 py-0.5 font-mono text-[11px] text-zinc-400">
          {{ store.logs.length }}
        </span>
        <ChevronDown
          class="h-4 w-4 text-zinc-400 transition-transform"
          :class="expanded ? 'rotate-180' : ''"
        />
      </button>

      <div v-if="expanded" class="flex items-center gap-1.5">
        <button
          v-for="lvl in (['all', 'info', 'warn', 'error', 'debug'] as const)"
          :key="lvl"
          type="button"
          class="rounded-md px-2 py-0.5 text-[11px] capitalize"
          :class="
            filter === lvl ? 'bg-violet-500/20 text-violet-200' : 'text-zinc-400 hover:bg-zinc-800'
          "
          @click="filter = lvl"
        >
          {{ lvl }}
        </button>
        <button
          type="button"
          title="Open logs folder"
          class="rounded-md p-1 text-zinc-400 hover:bg-zinc-800 hover:text-zinc-200"
          @click="store.openLogsFolder()"
        >
          <FolderOpen class="h-3.5 w-3.5" />
        </button>
        <button
          type="button"
          title="Clear logs"
          class="rounded-md p-1 text-zinc-400 hover:bg-zinc-800 hover:text-zinc-200"
          @click="store.clearLogs()"
        >
          <Trash2 class="h-3.5 w-3.5" />
        </button>
      </div>
    </div>

    <div
      v-if="expanded"
      class="min-h-0 flex-1 overflow-y-auto border-t border-white/8 bg-zinc-950/80 px-4 py-2.5 font-mono text-[11px] leading-relaxed"
    >
      <div v-if="filteredLogs.length === 0" class="py-4 text-center text-zinc-600">
        No log entries matching filter.
      </div>
      <div
        v-for="(entry, idx) in filteredLogs"
        :key="idx"
        class="flex gap-2 py-0.5"
      >
        <span class="shrink-0 text-zinc-600">{{ entry.timestamp }}</span>
        <span
          class="w-11 shrink-0 uppercase"
          :class="{
            'text-rose-400': entry.level === 'error',
            'text-amber-400': entry.level === 'warn',
            'text-emerald-400': entry.level === 'info',
            'text-zinc-500': entry.level === 'debug',
          }"
        >
          {{ entry.level }}
        </span>
        <span class="break-all text-zinc-300">{{ entry.message }}</span>
      </div>
    </div>
  </section>
</template>
