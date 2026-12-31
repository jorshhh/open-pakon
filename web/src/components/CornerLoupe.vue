<script setup lang="ts">
// A round magnifier over one corner of the selected box: the scan at full
// resolution, the corner in the middle, the part outside the crop hatched
// (dimming alone does not show on dark film). It holds a larger patch of the
// film than it shows, so the picture slides along while the corner is dragged.
import { computed, onBeforeUnmount, ref, watch } from 'vue';
import { roll } from '../state/roll';

const MAGNIFY = 2;                             // page px per scan px
const PATCH_ROWS = 640, PATCH_COLUMNS = 320;   // scan px loaded, along and across the film
const SPARE = 60;                              // scan px left beyond the view when the next patch is asked for
const props = defineProps<{
  end: 'left' | 'right';
  side: 'top' | 'bottom';
  row: number;      // the crop's end, in full rows along the film
  column: number;   // the crop's edge, in scan columns from the strip's bottom
  diameter: number; // page px
}>();

interface Patch { row: number; column: number; rows: number; columns: number; stamp: unknown; src: string }
const patch = ref<Patch | null>(null);
const failed = ref(false);
let loading = false;
let alive = true;

// Whether the patch still covers `spare` scan px round what the glass shows
// (or all the film there is).
function covers(p: Patch, spare: number, filmRows: number, filmColumns: number) {
  const reach = props.diameter / 2 / MAGNIFY + spare;
  const inside = (centre: number, start: number, length: number, film: number) =>
    Math.max(0, Math.min(film, centre - reach)) >= start && Math.max(0, Math.min(film, centre + reach)) <= start + length;
  return p.stamp === roll.previewStamp && inside(props.row, p.row, p.rows, filmRows) && inside(props.column, p.column, p.columns, filmColumns);
}
// One patch at a time; the corner may have moved on when it arrives.
async function load() {
  const meta = roll.meta;
  if (loading || !alive || !meta?.cols) return;
  if (patch.value && covers(patch.value, SPARE, meta.rows, meta.cols)) return;
  const rows = Math.min(PATCH_ROWS, meta.rows), columns = Math.min(PATCH_COLUMNS, meta.cols);
  const start = (centre: number, length: number, film: number) => Math.round(Math.max(0, Math.min(film - length, centre - length / 2)));
  const row = start(props.row, rows, meta.rows), column = start(props.column, columns, meta.cols);
  const stamp = roll.previewStamp;
  const image = new Image();
  image.src = `/api/loupe?row=${row}&column=${column}&rows=${rows}&columns=${columns}&t=${stamp}`;
  loading = true;
  try {
    await image.decode();
    patch.value = { row, column, rows, columns, stamp, src: image.src };
    failed.value = false;
  } catch {
    failed.value = true;
  }
  loading = false;
  if (!failed.value) load();
}
watch(() => [props.row, props.column, props.diameter, roll.previewStamp], load, { immediate: true });
onBeforeUnmount(() => { alive = false; });

// The patch placed so that the crop's corner is in the middle of the glass.
const place = computed(() => {
  const p = patch.value;
  if (!p) return {};
  return {
    width: p.rows * MAGNIFY + 'px',
    height: p.columns * MAGNIFY + 'px',
    transform: `translate(${props.diameter / 2 - (props.row - p.row) * MAGNIFY}px, ${props.diameter / 2 - (p.column + p.columns - props.column) * MAGNIFY}px)`,
  };
});
const inwards = computed(() => (props.end === 'left' ? { left: '50%', right: '0' } : { left: '0', right: '50%' }));
const outsideEnd = computed(() => (props.end === 'left' ? { left: '0', right: '50%' } : { left: '50%', right: '0' }));
const outsideSide = computed(() => ({ ...inwards.value, ...(props.side === 'top' ? { top: '0', bottom: '50%' } : { top: '50%', bottom: '0' }) }));
</script>

<template>
  <div class="glass pointer-events-none absolute -translate-1/2 overflow-hidden rounded-full bg-ink" :style="{ width: diameter + 'px', height: diameter + 'px' }">
    <img v-if="patch && !failed" :src="patch.src" :alt="`${side} ${end} corner, enlarged`" class="absolute top-0 left-0 max-w-none [image-rendering:pixelated]" :style="place" draggable="false">
    <div class="cut absolute inset-y-0" :style="outsideEnd"></div>
    <div class="cut absolute" :style="outsideSide"></div>
    <div class="absolute inset-y-0 left-1/2 w-0.5 -translate-x-1/2 bg-danger"></div>
    <div class="absolute inset-x-0 top-1/2 h-0.5 -translate-y-1/2 bg-danger"></div>
    <p v-if="failed" class="absolute inset-0 grid place-items-center bg-ink px-3 text-center font-mono text-small leading-normal text-surface">Could not load</p>
  </div>
</template>

<style scoped>
.glass { box-shadow: 0 0 0 3px #fff, 0 0 0 5px var(--color-ink), 0 6px 18px rgb(0 0 0 / 0.5); }
.cut {
  background:
    repeating-linear-gradient(45deg, rgb(255 90 90 / 0.6) 0 1.5px, transparent 1.5px 9px),
    rgb(0 0 0 / 0.4);
}
</style>
