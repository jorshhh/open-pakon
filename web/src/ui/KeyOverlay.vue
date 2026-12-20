<script setup lang="ts">
// Every key a space answers to, in groups, over the page (as an iPad shows
// its shortcuts). Esc or a click outside closes it.
import { onBeforeUnmount, onMounted } from 'vue';

defineProps<{ groups: { name: string; hints: { keys: string[]; what: string }[] }[] }>();
const emit = defineEmits<{ close: [] }>();
function onKey(e: KeyboardEvent) {
  if (e.key === 'Escape' || e.key === '?') { e.preventDefault(); e.stopImmediatePropagation(); emit('close'); }
}
onMounted(() => window.addEventListener('keydown', onKey, true));
onBeforeUnmount(() => window.removeEventListener('keydown', onKey, true));
</script>

<template>
  <div class="fixed inset-0 z-[100] flex items-center justify-center bg-black/70" @click.self="emit('close')">
    <div role="dialog" aria-label="Keyboard shortcuts"
         class="max-h-[85vh] w-[min(980px,94vw)] overflow-auto border-2 border-ink bg-surface p-6 shadow-modal">
      <div class="mb-4 flex items-center justify-between">
        <h2 class="font-display text-heading font-bold uppercase">Keys</h2>
        <button type="button" class="cursor-pointer border-2 border-ink bg-surface px-2.5 py-1 text-heading leading-none" aria-label="Close" @click="emit('close')">✕</button>
      </div>
      <div class="grid grid-cols-[repeat(auto-fit,minmax(13rem,1fr))] gap-x-8 gap-y-5">
        <section v-for="g in groups" :key="g.name">
          <h3 class="mb-2 border-b-2 border-ink pb-1 font-display text-small font-bold uppercase">{{ g.name }}</h3>
          <ul class="grid gap-1.5 font-mono text-small">
            <li v-for="h in g.hints" :key="h.what" class="flex items-center justify-between gap-3">
              <span>{{ h.what }}</span>
              <span class="flex shrink-0 gap-1">
                <kbd v-for="k in h.keys" :key="k" class="min-w-6 border border-ink bg-paper px-1.5 text-center font-semibold shadow-[1px_1px_0_0_var(--color-ink)]">{{ k }}</kbd>
              </span>
            </li>
          </ul>
        </section>
      </div>
    </div>
  </div>
</template>
