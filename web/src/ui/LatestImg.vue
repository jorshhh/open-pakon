<script setup lang="ts">
// An image that only loads the newest `src` asked for and keeps showing the
// last one until it is ready: quick clicks skip the renders in between and
// the picture never blanks. A `src` that fails is not asked for again
// until another one has loaded. With `lazy`, defers loading until near the viewport.
import { onBeforeUnmount, onMounted, ref, watch } from 'vue';

defineOptions({ inheritAttrs: false });
const props = defineProps<{ src: string; alt?: string; lazy?: boolean }>();
// the picture on show, width over height
const emit = defineEmits<{ ratio: [value: number] }>();
const host = ref<HTMLElement | null>(null);
const shown = ref('');
let visible = !props.lazy;
let alive = true;
let loading = '';
let want = '';
let failed = '';
let io: IntersectionObserver | null = null;

function next() {
  if (!alive || !visible || !want || loading || want === shown.value || want === failed) return;
  const s = (loading = want);
  const img = new Image();
  img.src = s;
  img.decode()
    .then(() => { if (alive) { shown.value = s; failed = ''; emit('ratio', img.naturalWidth / img.naturalHeight); } })
    .catch(() => { if (alive) failed = s; })
    .finally(() => {
      loading = '';
      if (alive) next();
    });
}
watch(() => props.src, s => { want = s; next(); }, { immediate: true });

onMounted(() => {
  if (!props.lazy || !host.value || typeof IntersectionObserver === 'undefined') {
    visible = true;
    next();
    return;
  }
  io = new IntersectionObserver(entries => {
    if (entries.some(e => e.isIntersecting)) {
      visible = true;
      next();
    }
  }, { rootMargin: '200px' });
  io.observe(host.value);
});

onBeforeUnmount(() => {
  alive = false;
  io?.disconnect();
  io = null;
});
</script>

<template>
  <div v-if="lazy" ref="host" class="size-full">
    <img v-if="shown" v-bind="$attrs" :src="shown" :alt="alt ?? ''" draggable="false">
  </div>
  <img v-else-if="shown" v-bind="$attrs" :src="shown" :alt="alt ?? ''" draggable="false">
</template>
