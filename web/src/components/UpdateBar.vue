<script setup lang="ts">
// A newer release is out (pakon-web update.rs). Shown until Later; it
// comes back at the next launch.
import { computed, onBeforeUnmount, ref } from 'vue';
import { postJSON } from '../api';
import { app } from '../state/app';
import Btn from '../ui/Btn.vue';

const u = computed(() => app.status?.update ?? null);
const busyMsg = ref('');
let busyTimer = 0;
onBeforeUnmount(() => clearTimeout(busyTimer));

const text = computed(() => {
  if (busyMsg.value) return busyMsg.value;
  if (!u.value) return '';
  // install: the app updates itself (Sparkle, WinSparkle) and restarts
  if (u.value.install) return `You have ${u.value.current}. Pakon restarts to update.`;
  const how = u.value.os === 'windows'
    ? 'Download the new installer, quit Pakon, and run it.'
    : u.value.os === 'linux'
    ? 'Download the new package, quit Pakon, and install it over this one.'
    : 'Download the new version, quit Pakon, and drag the new one into Applications to replace it.';
  return `You have ${u.value.current}. ${how}`;
});

async function get() {
  const d = await postJSON('/api/update/open').then(r => r.json());
  if (d.busy) {
    busyMsg.value = 'Finish the scan first.';
    clearTimeout(busyTimer);
    busyTimer = window.setTimeout(() => { busyMsg.value = ''; }, 3000);
    return;
  }
  if (d.installing) return;
  if (!d.opened) window.open(d.url, '_blank', 'noopener');
}
</script>

<template>
  <div v-if="u && !app.updateLater" role="status"
       class="-mt-4 mb-6 flex flex-wrap items-center gap-3.5 border-2 border-ink bg-accent px-4 py-3 shadow-hard">
    <svg class="size-6.5 shrink-0" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" aria-hidden="true"><path d="M12 3v12M7 10l5 5 5-5"/><path d="M4 15v5h16v-5"/></svg>
    <div class="min-w-0 flex-[1_1_260px] text-body leading-snug">
      <strong class="block font-display text-heading uppercase">Pakon {{ u.latest }} is out</strong>
      <span>{{ text }}</span>
    </div>
    <Btn variant="dark" @click="get">{{ u.install ? 'Install' : 'Download' }}</Btn>
    <Btn variant="ghost" @click="app.updateLater = true">Later</Btn>
  </div>
</template>
