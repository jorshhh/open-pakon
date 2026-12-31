<script setup lang="ts">
// The open raw, and processing it (the prescan: a long preview + detected
// frame centres), which opens the roll in Frames.
import { computed } from 'vue';
import { app, splitPath } from '../state/app';
import { FILMS, pick, processRaw, roll } from '../state/roll';
import Btn from '../ui/Btn.vue';
import Card from '../ui/Card.vue';
import InfoTip from '../ui/InfoTip.vue';
import MsgLine from '../ui/MsgLine.vue';
import ProgressBar from '../ui/ProgressBar.vue';

// file name on top, its folder underneath
const name = computed(() => (roll.path ? splitPath(roll.path).name : 'No raw open'));
const dir = computed(() => (roll.path ? splitPath(roll.path).dir : ''));
const dx = computed(() => roll.dx ? `DX: ${roll.dx.name ? roll.dx.name + ' · ' : ''}ISO ${roll.dx.iso}` : '');
// the scanner that made this raw has no EEPROM archive here: another unit's matrix stands in
// (the status of this raw, not of the one open before it)
const eeprom = computed(() => {
  const e = app.status?.roll_eeprom;
  return roll.path && e?.missing && e.path === roll.path ? e : null;
});
const eepromMsg = computed(() => {
  const e = eeprom.value;
  if (!e) return '';
  if (e.serial != null) {
    return e.archive
      ? `No calibration saved for scanner #${e.serial} — using another scanner's colours for now. Plug it in once to save it.`
      : `No calibration saved for scanner #${e.serial} — using generic colours for now. Plug it in once to save it.`;
  }
  return e.archive
    ? "This scan doesn't say which scanner made it — using the most recent scanner's colours. Plug in the original scanner to match it."
    : 'No scanner calibration saved on this computer — using generic colours for now. Plug your scanner in once to read it.';
});

const pencil = '<path d="M4 20h4L19 9l-4-4L4 16z"/><path d="M13 7l4 4"/>';
// another roll of the same kind: a scan's .raw, or a folder of planar RAWs
const change = () => pick(roll.planar ? 'planar' : 'raw');
const changeTip = computed(() => (roll.planar ? 'Open another folder of planar RAWs' : 'Open another raw'));
</script>

<template>
  <Card title="Process">
    <template #info>
      <InfoTip label="About opening a raw"
               tip="A .raw is read where it is, never copied. Its frames open in Frames, with any boxes you saved before. Planar RAWs (frames the Pakon software saved) open as a folder, one frame per file." />
    </template>
    <div :class="['flex flex-wrap items-center gap-3.5 border-2 border-ink px-3.5 py-3', roll.path ? 'bg-surface-2' : 'border-dashed']" :title="roll.path">
      <div class="min-w-0 flex-[1_1_220px] font-mono">
        <div :class="['truncate text-body', roll.path ? 'font-semibold' : 'text-muted']">{{ name }}</div>
        <div v-if="dir" class="mt-0.5 truncate text-small text-muted">{{ dir }}</div>
        <div v-if="dx" class="mt-0.5 truncate text-small text-muted">{{ dx }}</div>
        <div v-if="eeprom" class="mt-0.5 text-small text-danger" :title="eeprom.why">{{ eepromMsg }}</div>
      </div>
      <Btn variant="ghost" icon :title="changeTip" :aria-label="changeTip" :disabled="roll.processing" @click="change">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="square" aria-hidden="true" v-html="pencil"></svg>
      </Btn>
      <label class="flex items-center gap-2 font-mono text-body font-semibold">Film
        <select v-model="roll.film" aria-label="Film type of the raw" :disabled="roll.processing">
          <option v-for="f in FILMS" :key="f.id" :value="f.id">{{ f.name }}</option>
        </select>
      </label>
      <Btn :disabled="roll.processing || !roll.path" @click="processRaw">Process</Btn>
    </div>
    <ProgressBar :show="roll.processing" :value="roll.pct" :label="roll.step" />
    <MsgLine v-if="roll.procMsg.text" :msg="roll.procMsg" tag="div" class="mt-2" />
  </Card>
</template>
