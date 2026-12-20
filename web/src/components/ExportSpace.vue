<script setup lang="ts">
// Export: the exported frames, and saving them into the work folder.
import { computed, reactive, ref, watch } from 'vue';
import { postJSON, postSSE, store } from '../api';
import { msg, setBusy } from '../state/app';
import { exported } from '../state/exported';
import { roll } from '../state/roll';
import Btn from '../ui/Btn.vue';
import Card from '../ui/Card.vue';
import EmptyCard from '../ui/EmptyCard.vue';
import InfoTip from '../ui/InfoTip.vue';
import MsgLine from '../ui/MsgLine.vue';
import ProgressBar from '../ui/ProgressBar.vue';

const n = computed(() => exported.frames.length);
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

// Photo details written into the JPEGs and TIFFs: the camera (remembered),
// the film (blank = from the DX code) and a date per frame (a new roll
// starts them over).
const details = reactive({ camera: store.get('pakon-camera') ?? '', film: '', dates: {} as Record<number, string>, all: '' });
watch(() => details.camera, v => store.set('pakon-camera', v));
watch(() => roll.meta, () => { details.film = ''; details.dates = {}; details.all = ''; });
function dateAll() { for (const f of exported.frames) details.dates[f.index] = details.all; }

async function save(fmt: string) {
  saving.value = true;
  setBusy('export', true);
  result.value = msg();
  savedPath.value = '';
  prog.value = { show: true, value: 0, label: 'Starting…' };
  const info = { camera: details.camera, film: details.film, dates: details.dates };
  await postSSE('/api/save', { fmt, info }, ev => {
    if (ev.type === 'progress') prog.value = { show: true, value: ev.pct, label: ev.step };
    else if (ev.type === 'done') {
      prog.value.show = false;        // the message says it
      savedPath.value = ev.file || ev.folder || '';
      result.value = msg(ev.count === 1 && ev.file ? `Saved the ${ev.what}` : `Saved ${ev.count} ${ev.what}`, 'ok', savedPath.value);
    } else if (ev.type === 'error') {
      prog.value.show = false;
      result.value = msg(ev.message, 'err');
    }
  });
  saving.value = false;
  setBusy('export', false);
}
</script>

<template>
  <EmptyCard v-if="!n" title="Nothing exported yet">Export from <b>Adjust</b>.</EmptyCard>
  <template v-else>
    <Card :title="`Save ${n} frame${n === 1 ? '' : 's'}`" ruled>
      <div class="mb-3.5 font-mono text-body font-semibold" :title="exported.folder">{{ exported.folder || 'the work folder' }}</div>
      <div class="mb-3.5 flex flex-wrap items-center gap-3 font-mono text-body font-semibold">
        <label class="flex items-center gap-2">Camera
          <input v-model="details.camera" type="text" class="w-44" placeholder="Nikon FM2" aria-label="Camera">
        </label>
        <label class="flex items-center gap-2">Film
          <input v-model="details.film" type="text" class="w-44" placeholder="From DX" aria-label="Film">
        </label>
        <label class="flex items-center gap-2">Date
          <input v-model="details.all" type="date" aria-label="Date for every frame">
        </label>
        <Btn variant="ghost" :disabled="!details.all" title="This date on every frame" @click="dateAll">All frames</Btn>
        <InfoTip label="About details" tip="Written into JPEGs and TIFFs. Set a date per frame below." />
      </div>
      <div class="grid grid-cols-[repeat(auto-fit,minmax(200px,1fr))] gap-3">
        <Btn v-for="f in formats" :key="f.fmt" variant="ghost" :disabled="saving"
             class="bg-surface-2! px-4! py-3.5! text-left normal-case enabled:hover:bg-accent!" @click="save(f.fmt)">
          <span class="font-display text-heading font-bold uppercase">{{ f.name }}</span>
        </Btn>
      </div>
      <ProgressBar :show="prog.show" :value="prog.value" :label="prog.label" />
      <div class="mt-3 flex flex-wrap items-center gap-3">
        <MsgLine :msg="result" />
        <!-- only where the service can open a folder here (Mac, Linux desktop) -->
        <Btn v-if="savedPath && exported.reveal" variant="ghost" @click="postJSON('/api/reveal', { path: savedPath })">{{ exported.reveal }}</Btn>
      </div>
    </Card>

    <Card :title="`Frames (${n})`" ruled class="mt-1">
      <div class="grid grid-cols-[repeat(auto-fill,minmax(190px,1fr))] gap-4">
        <div v-for="f in exported.frames" :key="f.index" class="overflow-hidden border-2 border-ink bg-surface shadow-hard-sm">
          <img :src="`/api/frames/${f.index}/thumb?t=${exported.stamp}`" :alt="`Frame ${f.index}`" loading="lazy"
               class="block h-32.5 w-full border-b-2 border-ink bg-ink object-contain">
          <div class="flex items-center justify-between gap-2 bg-paper px-2.5 py-2 font-mono text-small font-semibold">
            Frame {{ f.index }}
            <input v-model="details.dates[f.index]" type="date" :aria-label="`Date of frame ${f.index}`" class="h-8! min-w-0 px-1! py-0! text-small!">
          </div>
        </div>
      </div>
    </Card>
  </template>
</template>
