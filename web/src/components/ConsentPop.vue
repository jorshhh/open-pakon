<script setup lang="ts">
// Crash reports / usage statistics: asked once; Settings changes it. A
// banner under the header, in the page, so it covers nothing.
import { computed, nextTick, ref, watch } from 'vue';
import { app } from '../state/app';
import { saveConsent } from '../telemetry';
import Btn from '../ui/Btn.vue';

const t = computed(() => app.status?.telemetry);
const crashes = ref(true);
const usage = ref(true);
const shown = computed(() => !!(t.value && t.value.available && !t.value.asked));
// Frames and Adjust fit themselves to the window: let them measure again
// when the banner comes or goes
watch(shown, () => nextTick(() => window.dispatchEvent(new Event('resize'))));
</script>

<template>
  <section v-if="shown" role="region" aria-labelledby="consent-title"
           class="mb-6 flex flex-wrap items-start gap-x-8 gap-y-3 border-2 border-ink bg-surface px-4 py-3.5 shadow-hard">
    <div class="min-w-0 flex-[1_1_320px]">
      <h2 id="consent-title" class="mb-1 font-display text-heading font-bold uppercase">Help improve Pakon</h2>
      <p class="text-body leading-snug">Send anonymous reports? No photos, nothing personal.</p>
      <details class="mt-1.5 text-small leading-snug text-muted">
        <summary class="cursor-pointer font-semibold text-ink">What's sent?</summary>
        <ul class="mt-1.5 ml-4 list-disc">
          <li>Crash reports: the error, and for a failed scan the scanner's last log lines.</li>
          <li>Usage: pages opened, how long scans, processing and exports take, film type, scan resolution, frame count, whether dust removal was on, the scanner's light calibration.</li>
          <li>Never: photos, file or folder names, your scanner's serial number. Reports carry a random ID.</li>
        </ul>
      </details>
    </div>
    <div class="grid gap-2 self-center font-mono text-small font-semibold uppercase">
      <label class="flex cursor-pointer items-center gap-2"><input v-model="crashes" type="checkbox"> Crash reports</label>
      <label class="flex cursor-pointer items-center gap-2"><input v-model="usage" type="checkbox"> Usage statistics</label>
    </div>
    <div class="flex flex-wrap items-center gap-2 self-center">
      <Btn @click="saveConsent(usage, crashes)">Save</Btn>
      <Btn variant="ghost" @click="saveConsent(false, false)">No thanks</Btn>
    </div>
  </section>
</template>
