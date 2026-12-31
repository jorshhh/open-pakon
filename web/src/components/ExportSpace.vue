<script setup lang="ts">
// Export: the exported frames, and saving them into the work folder.
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue';
import { postJSON, postSSE, store } from '../api';
import { app, msg, setBusy } from '../state/app';
import { exported } from '../state/exported';
import Btn from '../ui/Btn.vue';
import Card from '../ui/Card.vue';
import { fitHeight, useSelection } from '../ui/frames';
import EmptyCard from '../ui/EmptyCard.vue';
import FrameButton from '../ui/FrameButton.vue';
import InfoTip from '../ui/InfoTip.vue';
import MsgLine from '../ui/MsgLine.vue';
import ProgressBar from '../ui/ProgressBar.vue';

const n = computed(() => exported.frames.length);
// each thumbnail's width over height, by frame number
const ratios = ref<Record<number, number>>({});
const thumbLoaded = (index: number, ev: Event) => {
  const { naturalWidth, naturalHeight } = ev.target as HTMLImageElement;
  ratios.value[index] = naturalWidth / naturalHeight;
};
const formats = [
  { fmt: 'jpeg', name: 'JPEGs' },
  { fmt: 'tiff', name: 'TIFFs' },
  { fmt: 'raw', name: 'Raw negatives' },
  { fmt: 'planar', name: 'Pakon RAWs' },
  { fmt: 'contact', name: 'Contact sheet' },
];

const saving = ref(false);
const prog = ref({ show: false, value: 0, label: '' });
const result = ref(msg());
const savedPath = ref('');      // what Show in Finder / Open folder opens

// a new export starts clean: no message or folder from the last one
watch(() => exported.stamp, () => {
  result.value = msg();
  savedPath.value = '';
  prog.value = { show: false, value: 0, label: '' };
});

// Photo details written into the JPEGs and TIFFs: the camera and lens
// (remembered here), the film, notes (blank = from the DX code) and the date: one for the roll,
// or one per frame when asked for. Film and dates are kept in the roll's
// sidecar, saved as they change.
const details = reactive({ camera: store.get('pakon-camera') ?? '', lens: store.get('pakon-lens') ?? '', film: '', notes: '', date: '', perFrame: false, dates: {} as Record<number, string> });
watch(() => details.camera, v => store.set('pakon-camera', v));
watch(() => details.lens, v => store.set('pakon-lens', v));
let loading = false;
watch(() => exported.stamp, () => {
  loading = true;
  const d = exported.details;
  details.film = d?.film ?? '';
  details.notes = d?.notes ?? '';
  details.date = d?.date ?? '';
  details.perFrame = !!d?.per_frame;
  details.dates = Object.fromEntries(Object.entries(d?.dates ?? {}).map(([k, v]) => [Number(k), v]));
  nextTick(() => { loading = false; });
}, { immediate: true });
// each frame's date as saved: its own, or the roll's
const frameDates = () => details.perFrame
  ? details.dates
  : (details.date ? Object.fromEntries(exported.frames.map(f => [f.index, details.date])) : {});
let keepTimer = 0;
watch(() => [details.film, details.notes, details.date, details.perFrame, { ...details.dates }], () => {
  if (loading) return;
  clearTimeout(keepTimer);
  keepTimer = window.setTimeout(() => postJSON('/api/details', { film: details.film, notes: details.notes, date: details.date, per_frame: details.perFrame, dates: details.dates }).catch(() => {}), 400);
}, { deep: true });

// Date per frame: pick frames as in Adjust; the date field sets them all.
const cur = ref(0);
const { sel, pick, selectAll } = useSelection(() => n.value, cur);
watch(() => exported.stamp, () => { cur.value = 0; sel.value = n.value ? [0] : []; }, { immediate: true });
const selIdx = computed(() => sel.value.map(k => exported.frames[k]?.index).filter((i): i is number => i != null));
const selTitle = computed(() => (selIdx.value.length === 1 ? `Frame ${selIdx.value[0]}` : `${selIdx.value.length} frames`));
const selDate = computed<string>({
  get: () => {
    const ds = selIdx.value.map(i => details.dates[i] ?? '');
    return ds.length && ds.every(d => d === ds[0]) ? ds[0] : '';
  },
  set: v => { for (const i of selIdx.value) details.dates[i] = v; },
});
// every frame takes the selection's date
function syncDates() { const d = selDate.value; for (const f of exported.frames) details.dates[f.index] = d; }
// turning per-frame dates on starts every frame at the roll's date
watch(() => details.perFrame, on => {
  if (on && !loading && details.date) for (const f of exported.frames) details.dates[f.index] ??= details.date;
});
const short = (d?: string) => (d ? d.replace(/^(\d{4})-(\d\d)-(\d\d)$/, '$3.$2.$1').slice(0, 10) : '');

// The page fits the window, as Adjust does: frames and panel down to the bar.
const body = ref<HTMLElement | null>(null);
const boxH = ref(480);
let measureRaf = 0;
const measure = () => {
  measureRaf = 0;
  if (app.space !== 'export' || !body.value) return;
  boxH.value = fitHeight(body.value);
};
const scheduleMeasure = () => {
  if (app.space !== 'export' || measureRaf) return;
  measureRaf = requestAnimationFrame(measure);
};
watch(() => [app.space, n.value, details.perFrame], () => { if (app.space === 'export') nextTick(scheduleMeasure); });
onMounted(() => { window.addEventListener('resize', scheduleMeasure); nextTick(scheduleMeasure); });
onBeforeUnmount(() => {
  window.removeEventListener('resize', scheduleMeasure);
  if (measureRaf) cancelAnimationFrame(measureRaf);
});

// The formats ticked (remembered), saved one after another.
const picked = ref<string[]>((store.get('pakon-save-formats') ?? 'jpeg').split(',').filter(f => formats.some(x => x.fmt === f)));
watch(picked, v => store.set('pakon-save-formats', v.join(',')));

async function saveOne(fmt: string, info: object, k: number, of: number): Promise<boolean> {
  let done = false;
  await postSSE('/api/save', { fmt, info }, ev => {
    if (ev.type === 'progress') prog.value = { show: true, value: (k + ev.pct) / of, label: ev.step };
    else if (ev.type === 'done') done = true;
    else if (ev.type === 'error') result.value = msg(ev.message, 'err');
  });
  return done;
}

async function save() {
  const fmts = formats.map(f => f.fmt).filter(f => picked.value.includes(f));
  if (!fmts.length) return;
  saving.value = true;
  setBusy('export', true);
  result.value = msg();
  savedPath.value = '';
  prog.value = { show: true, value: 0, label: 'Starting…' };
  const info = { camera: details.camera, lens: details.lens, film: details.film, notes: details.notes, dates: frameDates() };
  let ok = true;
  try {
    for (const [k, f] of fmts.entries()) if (!(ok = await saveOne(f, info, k, fmts.length))) break;
    if (ok) {
      savedPath.value = exported.folder;
      result.value = msg('Saved', 'ok', exported.folder);
    }
  } finally {
    prog.value.show = false;        // the message says it
    saving.value = false;
    setBusy('export', false);
  }
}
</script>

<template>
  <EmptyCard v-if="!n" title="Nothing exported yet">Export from <b>Adjust</b>.</EmptyCard>
  <Card v-else ruled class="mb-0!">
    <template #title>Save {{ n }} frame{{ n === 1 ? '' : 's' }}</template>
    <template #tools>
      <div class="flex min-w-0 items-center gap-3 text-body">
        <span class="max-w-[40vw] truncate font-mono text-small font-semibold text-muted" :title="exported.folder">{{ exported.folder || 'the work folder' }}</span>
        <Btn v-if="details.perFrame" variant="ghost" class="shrink-0 py-1! text-small!" @click="selectAll">Select all</Btn>
      </div>
    </template>

    <div ref="body" class="flex flex-col gap-4 md:h-(--box-h) md:flex-row" :style="{ '--box-h': boxH + 'px' }">
      <!-- the frames -->
      <div class="max-h-[45vh] min-h-48 min-w-0 flex-1 overflow-y-auto border-2 border-ink bg-ink p-2.5 [scrollbar-color:var(--color-muted)_transparent] [scrollbar-width:thin] md:h-full md:max-h-none md:min-h-0">
        <div class="grid grid-cols-[repeat(auto-fill,minmax(150px,1fr))] gap-2">
          <div v-for="(f, k) in exported.frames" :key="f.index" class="grid aspect-[3/2]">
          <FrameButton :ratio="ratios[f.index]" :selected="details.perFrame && sel.includes(k)" :aria-label="`Frame ${f.index}`" :aria-pressed="details.perFrame && sel.includes(k)"
                  :disabled="!details.perFrame" @click="pick(k, $event)"
                  :class="details.perFrame && 'cursor-pointer'">
            <img :src="`/api/frames/${f.index}/thumb?t=${exported.stamp}`" :alt="`Frame ${f.index}`" loading="lazy" class="absolute inset-0 size-full object-contain" @load="thumbLoaded(f.index, $event)">
            <span :class="['absolute top-1 left-1 border border-black px-1.5 font-mono text-tiny font-bold', details.perFrame && sel.includes(k) ? 'bg-danger text-white' : 'bg-accent text-black']">{{ f.index }}</span>
            <span v-if="details.perFrame && details.dates[f.index]" class="absolute right-1 bottom-1 border border-black bg-surface px-1 font-mono text-tiny font-bold text-ink">{{ short(details.dates[f.index]) }}</span>
          </FrameButton>
          </div>
        </div>
      </div>

      <!-- the right column: details scroll when the window is short; save stays pinned -->
      <div class="flex min-h-0 w-full shrink-0 flex-col gap-2.5 md:h-full md:w-84">
        <div class="grid min-h-0 shrink content-start gap-1.5 border-2 border-ink bg-paper p-2.5 font-mono text-small font-semibold md:overflow-y-auto [scrollbar-color:var(--color-muted)_transparent] [scrollbar-width:thin]">
          <div class="flex items-center justify-between">
            <h3 class="font-display text-heading font-bold uppercase">Details</h3>
            <InfoTip label="About details" tip="Written into JPEGs and TIFFs." place="left" class="tip-below" />
          </div>
          <label class="grid grid-cols-[4.5rem_minmax(0,1fr)] items-center gap-2">
            <span>Camera</span>
            <input v-model="details.camera" type="text" class="h-8! w-full min-w-0" placeholder="Nikon FM2" aria-label="Camera">
          </label>
          <label class="grid grid-cols-[4.5rem_minmax(0,1fr)] items-center gap-2">
            <span>Lens</span>
            <input v-model="details.lens" type="text" class="h-8! w-full min-w-0" placeholder="50mm f/1.8" aria-label="Lens">
          </label>
          <label class="grid grid-cols-[4.5rem_minmax(0,1fr)] items-center gap-2">
            <span>Film</span>
            <input v-model="details.film" type="text" class="h-8! w-full min-w-0" placeholder="From DX" aria-label="Film">
          </label>
          <label v-if="!details.perFrame" class="grid grid-cols-[4.5rem_minmax(0,1fr)] items-center gap-2">
            <span>Date</span>
            <input v-model="details.date" type="date" class="h-8! w-full min-w-0" aria-label="Date of the roll">
          </label>
          <label class="flex cursor-pointer items-center gap-2 py-0.5">
            <input v-model="details.perFrame" type="checkbox"> Date per frame
          </label>
          <div v-if="details.perFrame" class="grid gap-1.5 border-t-2 border-ink pt-2">
            <div class="flex items-center justify-between gap-2">
              <span class="font-display text-body font-bold uppercase">{{ selTitle }}</span>
              <Btn variant="ghost" class="px-2! py-0.5! text-tiny!" :disabled="!selDate" title="This date on every frame" @click="syncDates">Same on all</Btn>
            </div>
            <label class="grid grid-cols-[4.5rem_minmax(0,1fr)] items-center gap-2">
              <span>Date</span>
              <input v-model="selDate" type="date" class="h-8! w-full min-w-0" :disabled="!sel.length" aria-label="Date of the selected frames">
            </label>
          </div>
          <textarea v-model="details.notes" rows="2" class="w-full resize-y text-body!" placeholder="Notes" aria-label="Notes"></textarea>
        </div>

        <div class="grid shrink-0 gap-2 border-2 border-ink bg-paper p-2.5">
          <div class="flex items-center justify-between gap-2">
            <h3 class="font-display text-heading font-bold uppercase">Save</h3>
            <MsgLine v-if="result.text && result.kind === 'ok'" :msg="result" class="text-small!" />
          </div>
          <div class="grid grid-cols-2 gap-x-2 gap-y-1.5">
            <label v-for="f in formats" :key="f.fmt" class="flex cursor-pointer items-center gap-1.5 font-mono text-small font-semibold">
              <input v-model="picked" type="checkbox" :value="f.fmt" :disabled="saving">
              <span class="truncate">{{ f.name }}</span>
            </label>
          </div>
          <ProgressBar :show="prog.show" :value="prog.value" :label="prog.label" class="mt-0!" />
          <MsgLine v-if="result.text && result.kind !== 'ok'" :msg="result" tag="div" class="text-small!" />
          <div class="flex flex-wrap gap-2">
            <Btn class="flex-1" :disabled="saving || !picked.length" @click="save">Save</Btn>
            <!-- only where the service can open a folder here (Mac, Linux desktop) -->
            <Btn v-if="savedPath && exported.reveal" variant="ghost" class="shrink-0 px-3! whitespace-nowrap" @click="postJSON('/api/reveal', { path: savedPath })">{{ exported.reveal }}</Btn>
          </div>
        </div>
      </div>
    </div>
  </Card>
</template>
