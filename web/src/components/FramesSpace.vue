<script setup lang="ts">
// Frames: place the crop boxes on the film strip (minilab style); Adjust
// takes them from there.
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import { post } from '../api';
import { app, rememberedRef, showSpace } from '../state/app';
import { roll } from '../state/roll';
import Btn from '../ui/Btn.vue';
import Card from '../ui/Card.vue';
import InfoTip from '../ui/InfoTip.vue';
import KeyHints from '../ui/KeyHints.vue';
import ProgressBar from '../ui/ProgressBar.vue';
import CornerLoupe from './CornerLoupe.vue';

const meta = computed(() => roll.meta);
const KEYS = [
  { keys: ['Click'], what: 'place' },
  { keys: ['Drag'], what: 'move' },
  { keys: ['Drag edge'], what: 'resize' },
  { keys: ['←', '→'], what: 'nudge' },
  { keys: ['↑', '↓'], what: 'previous / next' },
  { keys: ['Enter'], what: 'add' },
  { keys: ['Delete'], what: 'remove' },
  { keys: [/Mac/.test(navigator.platform) ? '⌥' : 'Alt'], what: 'hold: magnify the corners' },
];
const shown = computed(() => app.space === 'frames' && !!meta.value);

// ── The strip ────────────────────────────────────────────────────────────
const format = ref('full');
const wrap = ref<HTMLElement | null>(null);
const inner = ref<HTMLElement | null>(null);
const zoom = ref(1);              // strip px per preview px

watch(meta, m => { if (m) format.value = m.format || 'full'; });

const LOUPE_SWITCH_PX = 48;       // the loupes' switch under the strip

// The strip is drawn `zoom` times the preview JPEG, sized in a single pass
// from the strip container's top edge to the bottom bar so Frames fits
// without scrolling and without a double full-strip layout reflow.
async function fitStrip(resetScroll = true) {
  const m = meta.value;
  if (!m || !shown.value) return;
  await nextTick();
  const el = wrap.value;
  if (!el) return;
  const MIN = 160, MAX = 560;
  const top = el.getBoundingClientRect().top + window.scrollY;
  const below = parseFloat(getComputedStyle(document.body).paddingBottom) || 0;
  // Reserve padding/borders/scrollbar inside `.strip` (~52 px) + card bottom (~28 px).
  const avail = Math.floor(window.innerHeight - top - below - 80 - LOUPE_SWITCH_PX);
  zoom.value = Math.max(MIN, Math.min(MAX, avail)) / m.preview_h;
  await nextTick();
  if (resetScroll) {
    el.scrollLeft = 0;
    keepInView();
    el.focus({ preventScroll: true });
  }
}
// measured once it is on screen: a new roll, or coming back to Frames
watch(() => (shown.value ? meta.value : null), m => { if (m) fitStrip(true); });
let resizeRaf = 0;
const onResize = () => {
  if (!shown.value || resizeRaf) return;
  resizeRaf = requestAnimationFrame(() => {
    resizeRaf = 0;
    fitStrip(false);
  });
};

// Loupes over the selected box's corners: while Option (Alt) is held, or for
// as long as the switch under the strip is ticked.
const loupeSel = rememberedRef('pakon-frames-loupes', 'off', ['off', 'on'] as const);
const loupeHeld = ref(false);
const loupe = computed(() => loupeHeld.value || loupeSel.value === 'on');
function toggleLoupe() {
  loupeSel.value = loupeSel.value === 'on' ? 'off' : 'on';
  wrap.value?.focus({ preventScroll: true });   // the arrow keys go on working
}
function onLoupeKey(event: KeyboardEvent) {
  if (event.key !== 'Alt') return;
  loupeHeld.value = event.type === 'keydown' && shown.value;
  if (shown.value) event.preventDefault();   // Windows: not the menu bar
}
const releaseLoupe = () => { loupeHeld.value = false; };   // the key went up in another window
const stripScroll = ref(0);

const pxPerRow = () => (meta.value ? meta.value.scale * zoom.value : 1);   // full row -> strip px
const stripW = computed(() => (meta.value ? Math.round(meta.value.preview_w * zoom.value) : 0));
const stripH = computed(() => (meta.value ? Math.round(meta.value.preview_h * zoom.value) : 0));

// Box width (full-res rows) for the format selected. The service sizes each
// format for the scan's resolution (box_w; at Base 16 full 3000, half 1500,
// panoramic 5530).
// A size set by hand (Width, or All from the selected box) wins until the
// format is picked again.
const customW = ref(0);
const boxSize = () => customW.value || meta.value?.box_w?.[format.value] || meta.value?.frame_w || 0;

// Widths in mm on the film: a full-frame box is 36 mm wide.
const rowsPerMm = () => (meta.value?.box_w?.full || meta.value?.frame_w || 1) / 36;
const widthMm = computed(() => {
  const cp = roll.crops[roll.cur];
  return cp ? Math.round((cp.w / rowsPerMm()) * 10) / 10 : null;
});
function setWidthMm(ev: Event) {
  const el = ev.target as HTMLInputElement, mm = Number(el.value), cp = roll.crops[roll.cur];
  if (!cp || !(mm > 0)) { el.value = String(widthMm.value ?? ''); return; }
  cp.w = Math.max(minWidth(), Math.min(meta.value?.rows ?? Infinity, Math.round(mm * rowsPerMm())));
  el.value = String(widthMm.value ?? '');
}
// Every box (and each new one) takes the selected box's width, centres kept.
function sizeAll() {
  const cp = roll.crops[roll.cur];
  if (!cp) return;
  customW.value = cp.w;
  for (const b of roll.crops) b.w = cp.w;
  wrap.value?.focus({ preventScroll: true });
}

// The film before the first picture found (unexposed leader) is not shown:
// the strip starts a quarter pitch ahead of it, or at the leftmost box if
// one sits further left. The rows themselves are untouched.
const leadStart = computed(() => {
  const m = meta.value;
  return m?.first_frame != null ? Math.max(0, m.first_frame - Math.round(m.pitch / 4)) : 0;
});
const frozenStart = ref<number | null>(null);
const viewStart = computed(() => {
  if (frozenStart.value != null) return frozenStart.value;
  return Math.max(0, Math.min(leadStart.value, ...roll.crops.map(cp => cp.c - cp.w / 2)));
});
const hiddenPx = computed(() => Math.round(viewStart.value * pxPerRow()));

const boxes = computed(() => roll.crops.map((cp, i) => {
  const w = cp.w * pxPerRow();
  return { i, left: cp.c * pxPerRow() - w / 2, width: w };
}));
const active = computed(() => boxes.value[roll.cur] ?? null);

// The selected box's corners, for the loupes: where they are on the scan and
// on the page (from the strip's frame). One scrolled out of view has none.
const LOUPE_MAX_DIAMETER = 200, LOUPE_MIN_DIAMETER = 60, LOUPE_APART = 16;
const corners = computed(() => {
  const m = meta.value, box = roll.crops[roll.cur], el = wrap.value, film = inner.value;
  if (!loupe.value || !m || !box || !el || !film) return [];
  const top = el.clientTop + film.offsetTop;
  const diameter = Math.round(Math.max(LOUPE_MIN_DIAMETER, Math.min(LOUPE_MAX_DIAMETER, box.w * pxPerRow() - LOUPE_APART, stripH.value - LOUPE_APART)));
  return (['top', 'bottom'] as const).flatMap(side => (['left', 'right'] as const).map(end => {
    const row = end === 'left' ? box.c - box.w / 2 : box.c + box.w / 2;
    return {
      side, end, row, diameter,
      column: side === 'top' ? m.cols : 0,
      x: el.clientLeft + row * pxPerRow() - hiddenPx.value - stripScroll.value,
      y: side === 'top' ? top : top + stripH.value,
    };
  })).filter(corner => corner.x >= 0 && corner.x <= el.offsetWidth);
});

// Strip mode: where each cut strip starts on the film strip.
const strips = computed(() => meta.value?.strips ?? []);
const stripMarks = computed(() => strips.value.map((st, i) => ({ i, fed: st.fed, left: st.start * pxPerRow() })));
const title = computed(() => roll.crops.length ? `Confirm frames — ${roll.cur + 1} / ${roll.crops.length}` : 'Place the frames');

// keep the active box in view
function keepInView() {
  const w = wrap.value, cp = roll.crops[roll.cur];
  if (!w || !cp) return;
  // the whole box, not only its centre (a box wider than the view: centred)
  const x = cp.c * pxPerRow() - hiddenPx.value, half = (cp.w * pxPerRow()) / 2;
  if (x - half < w.scrollLeft || x + half > w.scrollLeft + w.clientWidth) w.scrollLeft = x - w.clientWidth / 2;
}
watch(() => [roll.cur, roll.crops.length], () => nextTick(keepInView));

function select(i: number) { roll.cur = i; }
function nudge(rows: number) {
  const m = meta.value, cp = roll.crops[roll.cur];
  if (!m || !cp) return;
  cp.c = Math.max(0, Math.min(m.rows, cp.c + rows));
  nextTick(keepInView);
}
const step = () => Math.max(4, Math.round((meta.value?.pitch ?? 0) * 0.004));   // micro (full rows)
function go(d: number) { roll.cur = Math.max(0, Math.min(roll.crops.length - 1, roll.cur + d)); }
// A new box of the selected size goes right after the last one (edge to
// edge), so full, half and panoramic frames tile when added in a run.
function addFrame() {
  const m = meta.value;
  if (!m) return;
  const w = boxSize(), last = roll.crops[roll.crops.length - 1];
  const c = last ? Math.min(m.rows, last.c + Math.round((last.w + w) / 2)) : leadStart.value + Math.round(w / 2);
  roll.crops.push({ c, w });
  roll.cur = roll.crops.length - 1;
}
function delFrame() {
  if (!roll.crops.length) return;
  roll.crops.splice(roll.cur, 1);
  roll.cur = Math.max(0, Math.min(roll.cur, roll.crops.length - 1));
}
// Changing the format resizes the selected box.
function formatChanged() {
  customW.value = 0;
  const cp = roll.crops[roll.cur];
  if (cp) cp.w = boxSize();
  wrap.value?.focus({ preventScroll: true });
}

// A click on the strip starts the current box there (its leading edge, not
// its centre, lands on the click).
function stripClick(e: MouseEvent) {
  if (!inner.value) return;
  const rect = inner.value.getBoundingClientRect();
  if (!roll.crops.length) { roll.crops.push({ c: 0, w: boxSize() }); roll.cur = 0; }
  const cp = roll.crops[roll.cur];
  cp.c = Math.round((e.clientX - rect.left) / pxPerRow() + cp.w / 2);
}

// Drag a box to move it; drag either end to make it narrower or wider (the
// other end stays put). Widths go to Adjust and the export per box.
type DragMode = 'move' | 'left' | 'right';
let drag: { mode: DragMode; i: number; x0: number; c0: number; w0: number } | null = null;
const dragging = ref<DragMode | null>(null);
let dragRaf = 0;
let pendingClientX = 0;
// narrowest box: a tenth of the frame pitch (full rows)
const minWidth = () => Math.max(16, Math.round((meta.value?.pitch ?? 0) * 0.1));

function applyDrag(clientX: number) {
  const m = meta.value, cp = drag && roll.crops[drag.i];
  if (!drag || !m || !cp) return;
  const px = clientX - drag.x0;
  if (!dragging.value && Math.abs(px) < 3) return;   // a click, not a drag
  if (!dragging.value) {
    dragging.value = drag.mode;
    frozenStart.value = viewStart.value;
  }
  const d = px / pxPerRow();
  const l0 = drag.c0 - drag.w0 / 2, r0 = drag.c0 + drag.w0 / 2;
  if (drag.mode === 'move') {
    cp.c = Math.round(Math.max(0, Math.min(m.rows, drag.c0 + d)));
    return;
  }
  // one end moves, the other stays
  const [l, r] = drag.mode === 'left'
    ? [Math.max(0, Math.min(r0 - minWidth(), l0 + d)), r0]
    : [l0, Math.min(m.rows, Math.max(l0 + minWidth(), r0 + d))];
  cp.w = Math.round(r - l);
  cp.c = Math.round(l + cp.w / 2);
}

function dragStart(e: PointerEvent, i: number, mode: DragMode) {
  if (e.button !== 0) return;
  const cp = roll.crops[i];
  if (!cp) return;
  select(i);
  drag = { mode, i, x0: e.clientX, c0: cp.c, w0: cp.w };
  (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  e.preventDefault();
}
function dragMove(e: PointerEvent) {
  if (!drag) return;
  pendingClientX = e.clientX;
  if (dragRaf) return;
  dragRaf = requestAnimationFrame(() => {
    dragRaf = 0;
    applyDrag(pendingClientX);
  });
}
function dragEnd() {
  if (dragRaf) {
    cancelAnimationFrame(dragRaf);
    dragRaf = 0;
    applyDrag(pendingClientX);
  }
  drag = null;
  dragging.value = null;
  frozenStart.value = null;
}

// Auto-frame: the OEM framing in the selected format replaces the boxes
// (their centres; a width applied to all boxes is kept).
const autoBusy = ref(false);
async function autoFrame() {
  const m = meta.value;
  if (!m) return;
  autoBusy.value = true;
  roll.framesError = '';
  try {
    const { data: d, error } = await post('/api/autoframe', { format: format.value }, 'auto-frame failed');
    if (error) throw new Error(error);
    m.format = d.format;
    m.pitch = d.pitch;
    // a width set by hand stays; otherwise the format's
    roll.crops = d.centres.map((c: number) => ({ c, w: customW.value || d.frame_w }));
    roll.cur = 0;
    if (!roll.crops.length) roll.framesError = 'No frames found in this format — place them by hand';
  } catch (err) {
    roll.framesError = (err as Error).message;
  }
  autoBusy.value = false;
  wrap.value?.focus({ preventScroll: true });
}

// keyboard: ←/→ nudge, ↑/↓ previous/next, Enter adds a
// box, Delete/Backspace removes the current one
function onKey(e: KeyboardEvent) {
  if (!shown.value || e.defaultPrevented) return;
  const t = e.target as HTMLElement | null;
  if (t?.closest?.('select, input, textarea, [role="dialog"]')) return;   // a form control has the keys
  const k = e.key;
  if (k === 'ArrowLeft') nudge(-step());
  else if (k === 'ArrowRight') nudge(step());
  else if (k === 'ArrowUp') go(-1);
  else if (k === 'ArrowDown') go(1);
  else if (k === 'Enter') addFrame();
  else if (k === 'Delete' || k === 'Backspace') delFrame();
  else return;
  e.preventDefault();
}
onMounted(() => {
  window.addEventListener('keydown', onKey);
  window.addEventListener('keydown', onLoupeKey);
  window.addEventListener('keyup', onLoupeKey);
  window.addEventListener('blur', releaseLoupe);
  window.addEventListener('resize', onResize);
});
onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKey);
  window.removeEventListener('keydown', onLoupeKey);
  window.removeEventListener('keyup', onLoupeKey);
  window.removeEventListener('blur', releaseLoupe);
  window.removeEventListener('resize', onResize);
  if (resizeRaf) cancelAnimationFrame(resizeRaf);
  if (dragRaf) cancelAnimationFrame(dragRaf);
});

</script>

<template>
  <!-- nothing to place yet: no roll, or still processing -->
  <Card v-if="!meta" class="px-6 py-12 text-center">
    <h2 class="font-display text-title font-bold uppercase">{{ roll.wait.title }}</h2>
    <p class="mt-1.5 text-body text-muted">{{ roll.wait.msg }}</p>
    <div class="mx-auto max-w-[420px]"><ProgressBar :show="roll.wait.pct != null" :value="roll.wait.pct" /></div>
  </Card>

  <Card v-else ruled>
    <template #title>{{ title }}</template>
    <template #info>
      <span v-if="strips.length > 1" class="border-2 border-ink px-2 py-0.5 font-mono text-small font-bold uppercase">{{ strips.length }} strips</span>
      <span v-if="meta?.dx_order" class="border-2 border-ink bg-accent px-2 py-0.5 font-mono text-small font-bold uppercase">DX order</span>
    </template>
    <KeyHints :hints="KEYS" />
    <div v-if="roll.framesError" class="mt-2.5 font-mono text-body font-semibold text-danger">{{ roll.framesError }}</div>

    <div class="mt-3.5 flex items-start gap-4">
    <div class="min-w-0 flex-1">
    <div class="relative">
    <div ref="wrap" tabindex="-1" @scroll="stripScroll = ($event.target as HTMLElement).scrollLeft" class="strip relative overflow-x-auto overflow-y-hidden border-2 border-ink bg-ink py-2.5 outline-none">
      <div ref="inner" class="relative my-2 leading-0" :style="{ width: stripW + 'px', marginLeft: -hiddenPx + 'px' }" @click.self="stripClick">
        <img :src="'/api/preview?t=' + roll.previewStamp" alt="film strip" class="block max-w-none"
             :style="{ width: stripW + 'px', height: stripH + 'px' }" @click="stripClick">
        <!-- everything but the selected box dimmed, to both ends of the strip
             (a spread shadow stops ~10000 px away, short of a long roll) -->
        <template v-if="active">
          <div class="pointer-events-none absolute inset-y-0 left-0 bg-black/65" :style="{ width: Math.max(0, active.left) + 'px' }"></div>
          <div class="pointer-events-none absolute inset-y-0 right-0 bg-black/65" :style="{ left: active.left + active.width + 'px' }"></div>
        </template>
        <div v-for="b in boxes" :key="b.i" @click.stop
             :class="['group absolute inset-y-0 box-border touch-none select-none',
                      dragging === 'move' ? 'cursor-grabbing' : 'cursor-grab',
                      b.i === roll.cur ? 'z-10 border-3 border-danger' : 'border-2 border-accent/80']"
             :style="{ left: b.left + 'px', width: b.width + 'px' }"
             @pointerdown="dragStart($event, b.i, 'move')" @pointermove="dragMove" @pointerup="dragEnd" @pointercancel="dragEnd">
          <span :class="['pointer-events-none absolute top-0.5 left-1 border border-black px-1 font-mono text-tiny leading-normal font-semibold',
                         b.i === roll.cur ? 'bg-danger text-white' : 'bg-accent text-black']">{{ b.i + 1 }}</span>
          <!-- the ends: drag to make the box narrower or wider -->
          <div v-for="end in (['left', 'right'] as const)" :key="end"
               :class="['absolute inset-y-0 z-10 flex w-6 cursor-ew-resize items-center justify-center', end === 'left' ? '-left-3' : '-right-3']"
               :title="end === 'left' ? 'Drag to move the left edge' : 'Drag to move the right edge'"
               @pointerdown.stop="dragStart($event, b.i, end)" @pointermove="dragMove" @pointerup="dragEnd" @pointercancel="dragEnd">
            <span :class="['size-4 rounded-full border-2 bg-white shadow-[0_0_0_2px_rgb(0_0_0/0.6)] transition-transform hover:scale-125',
                           b.i === roll.cur ? 'border-danger' : 'border-accent opacity-0 group-hover:opacity-100']"></span>
          </div>
        </div>
        <!-- strip mode: a line where each cut strip starts, its feed number below -->
        <template v-if="stripMarks.length > 1">
          <div v-for="m in stripMarks" :key="'s' + m.i" class="pointer-events-none absolute inset-y-0 z-20" :style="{ left: m.left + 'px' }">
            <div v-if="m.i > 0" class="absolute inset-y-0 -left-0.5 w-1 bg-surface"></div>
            <span class="absolute bottom-0.5 left-1.5 border border-black bg-surface px-1 font-mono text-tiny leading-normal font-bold whitespace-nowrap text-ink">Strip {{ m.fed }}</span>
          </div>
        </template>
      </div>
    </div>
    <!-- over the strip, not in it: they reach past its edges -->
    <TransitionGroup enter-active-class="transition-[opacity,scale] duration-150 ease-out motion-reduce:transition-none"
                     leave-active-class="transition-[opacity,scale] duration-100 ease-in motion-reduce:transition-none"
                     enter-from-class="scale-85 opacity-0" leave-to-class="scale-85 opacity-0">
      <CornerLoupe v-for="{ x, y, ...corner } in corners" :key="corner.side + corner.end" v-bind="corner" class="z-40" :style="{ left: x + 'px', top: y + 'px' }" />
    </TransitionGroup>
    </div>
    <div class="mt-3 flex items-center gap-2">
      <label class="inline-flex cursor-pointer items-center gap-2 font-mono text-body font-semibold uppercase">
        <input type="checkbox" :checked="loupeSel === 'on'" @change="toggleLoupe">
        Show corner loupes (use alt key to see momentarily)
      </label>
      <InfoTip label="About the corner loupes" tip="Shadows are brightened in the loupes, so a dark picture's edge shows against unexposed film. Don't judge exposure or colour by them: the strip and the exports are unchanged." />
    </div>
    </div>

    <!-- the right column: the box's size, the boxes, on to Adjust -->
    <div class="flex w-72 shrink-0 flex-col gap-3">
      <div class="grid gap-2 border-2 border-ink bg-paper p-3 font-mono text-body font-semibold">
        <div class="flex items-center justify-between">
          <h3 class="font-display text-heading font-bold uppercase">Box</h3>
          <InfoTip label="About width" tip="Full frame is 36 mm. Apply gives every box, and new ones, the selected box's width. Picking a format resets it." place="left" />
        </div>
        <label class="flex items-center justify-between gap-2">Format
          <select v-model="format" class="w-36" aria-label="Picture format" @change="formatChanged">
            <option value="full">Full frame</option>
            <option value="half">Half frame</option>
            <option value="pano">Panoramic</option>
          </select>
        </label>
        <label class="flex items-center justify-between gap-2">Width
          <span class="flex items-center gap-2">
            <input type="number" min="1" step="0.1" class="h-8! w-24" aria-label="Box width in mm"
                   :value="widthMm ?? ''" :disabled="widthMm == null" @change="setWidthMm" @keydown.enter="($event.target as HTMLInputElement).blur()">
            <span class="text-muted">mm</span>
          </span>
        </label>
        <Btn variant="ghost" class="py-1!" title="Every box this width" :disabled="!roll.crops.length" @click="sizeAll">Apply size to all boxes</Btn>
      </div>

      <div class="grid gap-2 border-2 border-ink bg-paper p-3">
        <h3 class="font-display text-heading font-bold uppercase">Frames</h3>
        <Btn variant="ghost" class="py-1!" title="Put a box on every frame" :disabled="autoBusy" @click="autoFrame">Auto-frame</Btn>
        <div class="grid grid-cols-2 gap-2">
          <Btn variant="ghost" class="py-1!" title="Add a box (Enter)" @click="addFrame">+ Add</Btn>
          <Btn variant="ghost" class="py-1!" title="Remove the selected box (Delete)" @click="delFrame">− Remove</Btn>
        </div>
      </div>

      <Btn :disabled="!roll.crops.length" @click="showSpace('adjust')">Adjust {{ roll.crops.length }} frames</Btn>
    </div>
    </div>
  </Card>
</template>
