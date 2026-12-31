<script setup lang="ts">
// Adjust: colour, density, contrast, saturation, turn and flip per frame,
// sharpening and dust removal for the roll, on the boxes placed in Frames,
// with live previews; then the export at full resolution. Edits stay on
// the boxes (roll.crops[i].e) and are saved with them at export. The page
// fits the window: the frames shrink to fit, it never scrolls.
import { computed, nextTick, onBeforeUnmount, onMounted, ref, toRef, watch } from 'vue';
import { postSSE, store } from '../api';
import { app, rememberedRef, setBusy, showSpace } from '../state/app';
import { colourOf, edited, editJSON, noEdit, withColour, type Edit, type EditJSON, type Slider } from '../state/edits';
import { loadFrames, resetExport } from '../state/exported';
import { engineKeyOf, roll, type ColorEngine } from '../state/roll';
import Btn from '../ui/Btn.vue';
import Card from '../ui/Card.vue';
import { fitHeight, useSelection } from '../ui/frames';
import EmptyCard from '../ui/EmptyCard.vue';
import FrameButton from '../ui/FrameButton.vue';
import InfoTip from '../ui/InfoTip.vue';
import KeyOverlay from '../ui/KeyOverlay.vue';
import LatestImg from '../ui/LatestImg.vue';

const meta = computed(() => roll.meta);
const MOD = /Mac|iPhone|iPad/.test(navigator.platform) ? '⌘' : 'Ctrl';
const KEY_GROUPS = [
  { name: 'Frames', hints: [
    { keys: ['Click'], what: 'Select' },
    { keys: ['⇧', 'Click'], what: 'A run' },
    { keys: [MOD, 'Click'], what: 'One more' },
    { keys: [MOD, 'A'], what: 'All' },
    { keys: ['←'], what: 'Previous' },
    { keys: ['→'], what: 'Next' },
  ] },
  { name: 'Colour', hints: [
    { keys: ['Q'], what: 'More cyan' }, { keys: ['W'], what: 'More red' },
    { keys: ['A'], what: 'More magenta' }, { keys: ['S'], what: 'More green' },
    { keys: ['Z'], what: 'More yellow' }, { keys: ['X'], what: 'More blue' },
  ] },
  { name: 'Tone', hints: [
    { keys: ['E'], what: 'Lighter' }, { keys: ['R'], what: 'Darker' },
    { keys: ['D'], what: 'Less contrast' }, { keys: ['F'], what: 'More contrast' },
    { keys: ['C'], what: 'Less saturation' }, { keys: ['V'], what: 'More saturation' },
    { keys: ['T'], what: 'Lift blacks' }, { keys: ['Y'], what: 'Deeper blacks' },
    { keys: ['G'], what: 'Dim whites' }, { keys: ['H'], what: 'Brighter whites' },
  ] },
  { name: 'Edit', hints: [
    { keys: ['['], what: 'Turn left' }, { keys: [']'], what: 'Turn right' },
    { keys: [MOD, 'C'], what: 'Copy edits' },
    { keys: [MOD, 'V'], what: 'Paste on selected' },
    { keys: ['⇧', MOD, 'V'], what: 'Paste on all' },
    { keys: ['?'], what: 'This list' },
  ] },
];
const showKeys = ref(false);
const n = computed(() => roll.crops.length);
// Colour edits and sharpening need the chosen engine's colour path (the
// scanner's EEPROM archive and its profile) or a slide; without them only
// turn and flip.
const engines = computed(() => meta.value?.engines ?? []);
// PSI 3 Premium is its own engine on the server, shown here as a box under PSI 3.
const PREMIUM = 'psi3premium';
const pickable = computed(() => engines.value.filter((e) => e.id !== PREMIUM));
const engineTip = computed(() => [...pickable.value, ...extEngines.value.filter((e) => e.about)]
  .map((e) => `${e.name}: ${e.about}`).join('\n'));
const hasPremium = computed(() => engines.value.some((e) => e.id === PREMIUM));
// Colour engines the program registered (status.engines) render colour negatives instead of the built-in
// ones, sliders and sharpening included, with controls of their own besides; listed as `ext:<id>`. One
// saved with the boxes that this program lacks falls back to the built-in choice.
const EXT = 'ext:';
const extEngines = computed(() => (meta.value?.film === 'c41' ? app.status?.engines ?? [] : []));
const extEngine = computed(() => (extEngines.value.some((e) => e.id === roll.engine) ? roll.engine : ''));
// the engine's own controls (slot k is the service's extra[k]): sliders per frame, choices and tick boxes for the roll
const extControls = computed(() => (extEngines.value.find((e) => e.id === extEngine.value)?.controls ?? []).map((c, k) => ({ ...c, k })));
const extChoices = computed(() => extControls.value.flatMap((c) => ('choice' in c ? [{ ...c, options: c.choice.options }] : [])));
const extChecks = computed(() => extControls.value.flatMap((c) => ('check' in c ? [{ ...c, on: c.check.on, off: c.check.off }] : [])));
function choiceOf(k: number) { return roll.engineRoll[extEngine.value]?.[k] ?? 0; }
function setChoice(k: number, v: number) {
  const l = [...(roll.engineRoll[extEngine.value] ?? [])];
  while (l.length <= k) l.push(0);
  l[k] = v;
  roll.engineRoll = { ...roll.engineRoll, [extEngine.value]: l };
}
const engineChoice = computed<string>({
  get: () => (extEngine.value ? EXT + extEngine.value : roll.colorEngine === PREMIUM ? 'psi3' : roll.colorEngine),
  set: (v) => {
    if (v.startsWith(EXT)) {
      roll.engine = v.slice(EXT.length);
      store.set('pakon-ext-engine', roll.engine);
    } else {
      roll.engine = '';
      roll.colorEngine = v as ColorEngine;
      store.set('pakon-ext-engine', '');
      engineChanged();
    }
  },
});
const premium = computed<boolean>({
  get: () => roll.colorEngine === PREMIUM,
  set: (on) => { roll.colorEngine = on ? PREMIUM : 'psi3'; engineChanged(); },
});
const premiumTip = computed(() => engines.value.find((e) => e.id === PREMIUM)?.about ?? '');
const adjustable = computed(() => !!extEngine.value || !!(isSlide.value
  ? meta.value?.adjustable
  : engines.value.find((e) => e.id === colorEngine.value)?.adjustable ?? meta.value?.adjustable));
const isSlide = computed(() => meta.value?.film === 'slide');
const colorEngine = computed<ColorEngine>(() => (isSlide.value ? 'psi3' : roll.colorEngine));
// Colour edits are the engine's they were made with: switching engine puts the boxes' colour edits by under
// the old engine and takes the new one's (turns and flips stay). A roll just opened takes its engine's.
const engineKey = computed(() => engineKeyOf(colorEngine.value, extEngine.value));
function syncEdits(key: string) {
  if (!meta.value || roll.editsKey === key) return;
  for (const c of roll.crops) {
    const by = { ...(c.by ?? {}) };
    if (roll.editsKey) { const own = colourOf(c.e); if (own) by[roll.editsKey] = own; else delete by[roll.editsKey]; }
    c.e = sliderSlots(withColour(c.e, by[key]));
    delete by[key];
    c.by = by;
  }
  roll.editsKey = key;
}
// A registered engine's edit with only its per-frame sliders in `x`: the page sends the roll's choices and tick
// boxes in each frame's `extra` too, and a roll saved that way would otherwise come back with them in every frame.
function sliderSlots(e?: Edit): Edit | undefined {
  if (!e || !extEngine.value || !extControls.value.length) return e;
  const keep = new Set(extControls.value.flatMap((c) => ('slider' in c ? [c.k] : [])));
  const out = { ...e, x: (e.x ?? []).map((v, k) => (keep.has(k) ? v : 0)) };
  return edited(out) ? out : undefined;
}
watch([engineKey, () => roll.crops, meta], () => syncEdits(engineKey.value), { immediate: true });
// the other engines' colour edits, per box, for the saved boxes
function editsByEngine() {
  const keys = new Set(roll.crops.flatMap(c => Object.keys(c.by ?? {})));
  const out: Record<string, EditJSON[]> = {};
  for (const k of keys) if (k !== engineKey.value) out[k] = roll.crops.map(c => editJSON(c.by?.[k]));
  return out;
}
const shown = computed(() => app.space === 'adjust' && !!meta.value && n.value > 0);

// ── View: the whole roll, 4 or 2 at a time, or one ──────────────────────
const VIEWS = ['roll', '4', '2', '1'] as const;
type View = (typeof VIEWS)[number];
const view = rememberedRef<View>('pakon-adjust-view', 'roll', VIEWS);

// ── Fit to the window ────────────────────────────────────────────────────
// The frames' box runs from where it starts to the bottom bar; the frames
// are sized to fill it (3:2 cells, each picture outlined at its own shape).
const area = ref<HTMLElement | null>(null);
const box = ref({ w: 800, h: 500 });
const GAP = 8, PAD = 10, STRIP = 72, ARROW = 54, STATUS = 36;
let measureRaf = 0;
function measure() {
  measureRaf = 0;
  const el = area.value;
  if (!el || !shown.value) return;
  // the status line goes under the frames
  box.value = { w: el.clientWidth, h: fitHeight(el, STATUS) };
}
function scheduleMeasure() {
  if (!shown.value || measureRaf) return;
  measureRaf = requestAnimationFrame(measure);
}
let ro: ResizeObserver | null = null;
onMounted(() => {
  window.addEventListener('resize', scheduleMeasure);
  window.addEventListener('keydown', onKey);
});
onBeforeUnmount(() => {
  window.removeEventListener('resize', scheduleMeasure);
  window.removeEventListener('keydown', onKey);
  ro?.disconnect();
  if (measureRaf) cancelAnimationFrame(measureRaf);
  clearTimeout(stripTimer);
});
watch(area, el => {
  ro?.disconnect();
  if (el) { ro = new ResizeObserver(scheduleMeasure); ro.observe(el); }
});

// cells: c across, r down, cw × ch px each, fitted into w × h
function fit(c: number, r: number, w: number, h: number) {
  const cw = Math.max(40, Math.min((w - GAP * (c - 1)) / c, ((h - GAP * (r - 1)) / r) * 1.5));
  return { c, cw: Math.floor(cw), ch: Math.floor(cw / 1.5) };
}
// each picture's width over height, as rendered (turned, with its box's width)
const ratios = ref<Record<number, number>>({});
const stripRatios = ref<Record<number, number>>({});
const PER: Record<View, number> = { roll: 0, '4': 4, '2': 2, '1': 1 };
const grid = computed(() => {
  const w = box.value.w - 2 * PAD - 4, h = box.value.h - 2 * PAD - 4;
  if (view.value === 'roll') {
    let best = fit(1, n.value, w, h);
    for (let c = 2; c <= n.value; c++) {
      const g = fit(c, Math.ceil(n.value / c), w, h);
      if (g.cw > best.cw) best = g;
    }
    return best;
  }
  const hh = h - STRIP - GAP;
  if (view.value === '1') return fit(1, 1, w - 2 * ARROW, hh);
  return view.value === '4' ? fit(2, 2, w, hh) : fit(2, 1, w, hh);
});
// the frames shown: all of them, or the page holding the current one
const cur = computed(() => Math.min(roll.cur, Math.max(0, n.value - 1)));
const visible = computed(() => {
  const per = PER[view.value];
  if (!per) return roll.crops.map((_, i) => i);
  const start = Math.floor(cur.value / per) * per;
  return Array.from({ length: Math.min(per, n.value - start) }, (_, k) => start + k);
});
// the preview size the cells need: the kept 1000 px, or larger to fill them
const px = computed(() => {
  const v = Math.ceil(Math.max(grid.value.cw, 1) * (window.devicePixelRatio || 1));
  return v <= 1000 ? 1000 : Math.min(3000, Math.ceil(v / 500) * 500);
});

// ── Previews: the service renders the boxes small once, then any frame
// with any edit on request ────────────────────────────────────────────────
const boxKey = () => JSON.stringify(roll.crops.map(c => [Math.round(c.c), Math.round(c.w)]));
const prepKey = () => JSON.stringify({
  b: roll.crops.map(c => [Math.round(c.c), Math.round(c.w)]),
  e: colorEngine.value,
  x: extEngine.value,
});
const opened = ref('');           // the boxes + colour engine the service's previews are of
const stamp = ref(0);
// each preview set's stamp: a set the service kept comes back with its old stamp, so the browser
// shows the images it already has
const stamps = new Map<string, number>();
const status = ref({ busy: false, value: null as number | null, label: '', error: false });
const preparing = ref(false);
const prepFailed = ref(false);
// the boxes the service's previews are of: while a new engine's previews are made, the last ones stay
// on screen (under the overlay) as long as the boxes have not moved
const openedBoxes = ref('');
const showImgs = computed(() => !!opened.value && openedBoxes.value === boxKey());

async function openPreviews() {
  const key = prepKey();
  if (preparing.value || key === opened.value) return;
  preparing.value = true;
  prepFailed.value = false;
  status.value = { busy: true, value: null, label: 'Preparing the previews', error: false };
  setBusy('adjust', true);
  const done = { st: 0 };   // the new set's stamp, once made
  try {
    await postSSE('/api/adjust/open', {
      centres: roll.crops.map(c => Math.round(c.c)),
      widths: roll.crops.map(c => Math.round(c.w)),
      color_engine: colorEngine.value,
      engine: extEngine.value,
    }, ev => {
      // the service's "Done" is not yet: the pictures are still to come (loadFirst)
      if (ev.type === 'progress') { if (ev.step !== 'Done') status.value = { busy: true, value: ev.pct, label: ev.step, error: false }; }
      else if (ev.type === 'done') done.st = (ev.cached && stamps.get(key)) || Date.now();
      else if (ev.type === 'error') {
        prepFailed.value = true;
        status.value = { busy: false, value: null, label: ev.message ?? 'Could not prepare the previews', error: true };
      }
    });
    if (done.st) {
      // keep the overlay until the frames on screen have their new pictures: an engine's first renders can wait on
      // roll-wide work it does after opening (FDIA's face detection and class stage), and the old pictures would
      // stay up meanwhile; the page's images then come from the browser's cache
      await loadFirst(done.st);
      opened.value = key; openedBoxes.value = JSON.stringify(JSON.parse(key).b);
      stamp.value = done.st;
      stamps.set(key, stamp.value); status.value = { busy: false, value: null, label: '', error: false };
    }
  } finally {
    preparing.value = false;
    setBusy('adjust', false);
  }
  // the boxes or colour engine changed while these were made
  if (shown.value && !status.value.error && prepKey() !== opened.value) openPreviews();
}
watch(meta, () => { opened.value = ''; stamps.clear(); });   // a new roll
watch(() => (shown.value ? prepKey() : null), k => { if (k) openPreviews(); }, { immediate: true });

// A frame's edit as the service takes it: with a registered engine, its sliders from the frame and its
// choices from the roll, together as `extra`.
function frameJSON(i: number, colour = true): EditJSON {
  const j = editJSON(roll.crops[i]?.e, colour, false);
  if (!extEngine.value) return j;
  const x = roll.crops[i]?.e?.x ?? [];
  const extra = extControls.value.map((c) => ('slider' in c ? (colour ? Math.round(x[c.k] ?? 0) : 0) : 'hidden' in c ? 0 : choiceOf(c.k)));
  if (extra.some((v) => v)) j.extra = extra;
  return j;
}
// The pictures the frames on screen will ask for under preview set `st`, loaded (each at most a minute; one that
// fails is left to the page), with the count on the status line.
async function loadFirst(st: number) {
  const want = visible.value.map((i) => src(i, px.value, true, st));
  let n = 0;
  const show = () => { status.value = { busy: true, value: n / want.length, label: `Rendering the previews ${n} / ${want.length}`, error: false }; };
  show();
  const one = (u: string) => {
    const img = new Image();
    img.src = u;
    const t = new Promise<void>((r) => setTimeout(r, 60_000));
    return Promise.race([img.decode().catch(() => {}), t]).then(() => {
      n += 1;
      show();
    });
  };
  await Promise.all(want.map(one));
}
// the last URL each image asked for: while a new set of previews is prepared, the images keep it, so an edit
// changed meanwhile (an engine switch takes that engine's) asks nothing of a set that is not there yet
const lastSrc = new Map<string, string>();
function src(i: number, size: number, colour = true, st?: number) {
  const k = `${i}|${size}|${colour}`;
  if (st === undefined && preparing.value && lastSrc.has(k)) return lastSrc.get(k)!;
  const u = srcAt(i, size, colour, st ?? stamp.value);
  if (st === undefined) lastSrc.set(k, u);
  return u;
}
function srcAt(i: number, size: number, colour: boolean, st: number) {
  const q = new URLSearchParams(Object.entries(frameJSON(i, colour)).map(([k, v]) => [k, String(v)]));
  // the roll's sharpening shows on the previews too (made on the preview, so a rough guide to the export's)
  if (colour && adjustable.value && sharpen.value !== 'off') q.set('sharpen', sharpen.value);
  q.set('px', String(size));
  q.set('t', String(st));
  return `/api/adjust/${i + 1}?${q}`;
}

// ── Selection: click one, Shift a run, ⌘/Ctrl one more, ⌘/Ctrl-A all ───
const { sel, pick, selectAll } = useSelection(() => n.value, toRef(roll, 'cur'));
const selSet = computed(() => new Set(sel.value));
// a selection is of positions: boxes added, removed or moved in Frames
// start it over at the current frame when Adjust becomes visible (avoiding
// JSON.stringify work on every pointermove while Adjust is hidden via v-show)
let lastBoxKey = '';
watch(shown, on => {
  if (!on) return;
  const k = boxKey();
  if (lastBoxKey && k !== lastBoxKey) sel.value = [cur.value];
  lastBoxKey = k;
  nextTick(scheduleMeasure);
}, { immediate: true });

// Filmstrip URLs: updated immediately when views/stamps change, and debounced
// during rapid slider edits so the main pane keeps full server priority.
const stripUrls = ref<string[]>([]);
let stripTimer = 0;
function syncStripUrls() {
  clearTimeout(stripTimer);
  if (!showImgs.value || view.value === 'roll') return;
  stripUrls.value = roll.crops.map((_, i) => src(i, 1000));
}
watch([showImgs, view, stamp, n], syncStripUrls, { immediate: true });
watch(() => (shown.value && view.value !== 'roll' ? roll.crops.map(c => c.e) : null), v => {
  if (!v || !showImgs.value) return;
  clearTimeout(stripTimer);
  stripTimer = window.setTimeout(syncStripUrls, 220);
}, { deep: true });
function go(d: number) { pick(Math.max(0, Math.min(n.value - 1, cur.value + d))); }
const panelTitle = computed(() => (sel.value.length === 1 ? `Frame ${sel.value[0] + 1}` : `${sel.value.length} frames`));

// the strip under the page views keeps the current frame in sight
const strip = ref<HTMLElement | null>(null);
watch(cur, i => nextTick(() => strip.value?.children[i]?.scrollIntoView({ block: 'nearest', inline: 'nearest' })));

// ── The controls ─────────────────────────────────────────────────────────
// Colour pairs as their colours; the others as − / + in ink.
const ROWS: { k: Slider; name: string; lo?: string; hi?: string; less: string; more: string; max: number }[] = [
  { k: 'cr', name: 'C · R', lo: '#00aeef', hi: '#e53935', less: 'More cyan', more: 'More red', max: 20 },
  { k: 'mg', name: 'M · G', lo: '#e6007e', hi: '#2e9e44', less: 'More magenta', more: 'More green', max: 20 },
  { k: 'yb', name: 'Y · B', lo: '#ffd500', hi: '#1e5bd8', less: 'More yellow', more: 'More blue', max: 20 },
  { k: 'dn', name: 'Density', less: 'Lighter', more: 'Darker', max: 20 },
  { k: 'ct', name: 'Contrast', less: 'Less contrast', more: 'More contrast', max: 20 },
  { k: 'sat', name: 'Saturation', less: 'Less saturation', more: 'More saturation', max: 5 },
  { k: 'bk', name: 'Black', less: 'Lift blacks', more: 'Deeper blacks', max: 20 },
  { k: 'wt', name: 'White', less: 'Dim whites', more: 'Brighter whites', max: 20 },
];
// A slider row: its value in clicks on an edit, and setting it; `unit` the value shown per click.
interface Row { key: string; name: string; lo?: string; hi?: string; less: string; more: string; max: number; unit: number; get: (e?: Edit) => number; set: (e: Edit, v: number) => void }
const builtInRows: Row[] = ROWS.map(r => ({ ...r, key: r.k, unit: 1, get: e => e?.[r.k] ?? 0, set: (e, v) => { e[r.k] = v; } }));
// a registered engine's sliders keep their values in its units (Edit.x)
const extRows = computed<Row[]>(() => extControls.value.flatMap(c => ('slider' in c ? [{
  key: 'x' + c.k, name: c.name, less: c.slider.less, more: c.slider.more, max: c.slider.max, unit: c.slider.unit,
  get: (e?: Edit) => Math.round((e?.x?.[c.k] ?? 0) / c.slider.unit),
  set: (e: Edit, v: number) => { const x = [...(e.x ?? [])]; while (x.length <= c.k) x.push(0); x[c.k] = v * c.slider.unit; e.x = x; },
}] : [])));
// the selection's value, or null when the frames differ
function value(r: Row): number | null {
  const vs = sel.value.map(i => r.get(roll.crops[i]?.e));
  return vs.every(v => v === vs[0]) ? vs[0] ?? 0 : null;
}
const rows = computed(() => [...builtInRows, ...extRows.value].map(r => {
  const v = value(r);
  const u = v == null ? null : v * r.unit;
  return { ...r, v, text: u == null ? '—' : u > 0 ? `+${u}` : String(u), pos: v == null ? 50 : 50 + (50 * v) / r.max };
}));

function edit(fn: (e: Edit) => void) {
  for (const i of sel.value) {
    const c = roll.crops[i];
    if (!c) continue;
    const e = c.e ? { ...c.e } : noEdit();
    fn(e);
    c.e = edited(e) ? e : undefined;
  }
}
function step(r: Row, d: number) {
  edit(e => { r.set(e, Math.max(-r.max, Math.min(r.max, r.get(e) + d))); });
}
const turn = (deg: number) => edit(e => { e.rot = (((e.rot + deg) % 360) + 360) % 360; });
const flipH = () => edit(e => { e.fh = !e.fh; });
const flipV = () => edit(e => { e.fv = !e.fv; });
// The sliders: a click or drag sets the value under the pointer.
let sliding: string | null = null;
function valueAt(r: Row, e: PointerEvent) {
  const b = (e.currentTarget as HTMLElement).getBoundingClientRect();
  const f = (e.clientX - b.left) / Math.max(1, b.width);
  return Math.max(-r.max, Math.min(r.max, Math.round((f * 2 - 1) * r.max)));
}
function setTo(r: Row, v: number) { edit(e => { r.set(e, v); }); }
function slideStart(r: Row, e: PointerEvent) {
  if (e.button !== 0) return;
  (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  sliding = r.key;
  setTo(r, valueAt(r, e));
}
function slideMove(r: Row, e: PointerEvent) {
  if (sliding !== r.key) return;
  const v = valueAt(r, e);
  if (v !== value(r)) setTo(r, v);
}
function slideEnd() { sliding = null; }
function slideKey(r: Row, e: KeyboardEvent) {
  const k = e.key;
  if (k === 'Home') setTo(r, -r.max);
  else if (k === 'End') setTo(r, r.max);
  else return;
  e.preventDefault();
}
function reset() { for (const i of sel.value) if (roll.crops[i]) roll.crops[i].e = undefined; }

// One view: hold to see the frame without its colour edits.
const original = ref(false);

// Copy / paste of a frame's edits (⇧ pastes onto every frame).
let clip: Edit | null = null;
function copyEdits() { clip = { ...(roll.crops[cur.value]?.e ?? noEdit()) }; }
function pasteEdits(all: boolean) {
  const c = clip;
  if (!c) return;
  const targets = all ? roll.crops.map((_, i) => i) : sel.value;
  for (const i of targets) {
    const crop = roll.crops[i];
    if (crop) crop.e = edited(c) ? { ...c } : undefined;
  }
}
// Frontier-style keys: pairs of keys nudge a slider down / up.
const SLIDER_KEYS: Record<string, [Slider, number]> = {
  q: ['cr', -1], w: ['cr', 1], a: ['mg', -1], s: ['mg', 1], z: ['yb', -1], x: ['yb', 1],
  e: ['dn', -1], r: ['dn', 1], d: ['ct', -1], f: ['ct', 1], c: ['sat', -1], v: ['sat', 1],
  t: ['bk', -1], y: ['bk', 1], g: ['wt', -1], h: ['wt', 1],
};

// keyboard: ← → previous / next frame, ⌘/Ctrl-A every frame, the rest above
function onKey(e: KeyboardEvent) {
  if (!shown.value || e.defaultPrevented) return;
  const t = e.target as HTMLElement | null;
  if (t?.closest?.('select, input, textarea, [role="dialog"]')) return;
  const key = e.key.toLowerCase();
  if ((e.metaKey || e.ctrlKey) && key === 'a') selectAll();
  else if ((e.metaKey || e.ctrlKey) && key === 'c') copyEdits();
  else if ((e.metaKey || e.ctrlKey) && key === 'v') pasteEdits(e.shiftKey);
  else if (e.metaKey || e.ctrlKey || e.altKey) return;
  else if (e.key === 'ArrowLeft') go(-1);
  else if (e.key === 'ArrowRight') go(1);
  else if (e.key === '?') showKeys.value = true;
  else if (e.key === '[') turn(-90);
  else if (e.key === ']') turn(90);
  else if (SLIDER_KEYS[key] && adjustable.value) {
    const [k, d] = SLIDER_KEYS[key];
    step(builtInRows.find(r => r.key === k)!, d);
  } else return;
  e.preventDefault();
}

// ── Export: dust removal, then every box at full resolution ─────────────
// Dust removal needs the scan's infrared channel, and older raws may lack
// the calibration's IR table. Silver B&W gets none (silver blocks IR as dust
// does): the prescan leaves meta.ice off for it. On by default wherever it
// can run; turning it off is remembered in this browser.
const iceOk = computed(() => !!meta.value?.ice);
// Why the box is off, on hover.
const iceOff = computed(() => meta.value?.film === 'bw'
  ? 'Off for silver B&W: the silver blocks infrared just as dust does.'
  : 'This scan has no infrared channel to find dust with.');
const ice = ref(store.get('pakon-ice') !== '0');
watch(ice, v => store.set('pakon-ice', v ? '1' : '0'));
// Sharpening for the whole roll: the engine's sharpening at 1 / 2 / 3 TLX
// clicks, on the export and the previews.
const SHARPEN = ['off', 'low', 'medium', 'high'] as const;
const sharpen = rememberedRef('pakon-sharpen', 'off', SHARPEN);

function engineChanged() { store.set('pakon-color-engine', roll.colorEngine); }

const exporting = ref(false);
async function exportFrames() {
  exporting.value = true;
  setBusy('adjust', true);
  status.value = { busy: true, value: 0, label: 'Exporting', error: false };
  resetExport();
  try {
    await postSSE('/api/export_frames', {
      centres: roll.crops.map(c => Math.round(c.c)),
      widths: roll.crops.map(c => Math.round(c.w)),
      edits: roll.crops.map((_, i) => frameJSON(i)),
      edits_by_engine: editsByEngine(),
      ice: ice.value && iceOk.value,
      sharpen: sharpen.value,
      color_engine: colorEngine.value,
      engine: extEngine.value,
      engine_roll: roll.engineRoll,
    }, ev => {
      if (ev.type === 'progress') status.value = { busy: true, value: ev.pct, label: ev.step, error: false };
      else if (ev.type === 'done') {
        status.value = { busy: true, value: 1, label: 'Done', error: false };
        loadFrames().then(() => { status.value = { busy: false, value: null, label: '', error: false }; showSpace('export'); });
      } else if (ev.type === 'error') status.value = { busy: false, value: null, label: ev.message ?? 'Export failed', error: true };
    });
  } finally {
    exporting.value = false;
    setBusy('adjust', false);
  }
}

// the roll box's menus: one width, so their edges line up
const selCls = 'w-32';
const btnCls = 'grid size-11 shrink-0 cursor-pointer place-items-center border-2 border-ink bg-surface hover:bg-accent';
// the panel's turn and flip buttons: square, sized to the window height
const toolCls = 'grid size-[clamp(1.75rem,5vh,2.5rem)] shrink-0 cursor-pointer place-items-center border-2 border-ink bg-surface hover:bg-accent';
</script>

<template>
  <EmptyCard v-if="!meta" title="No roll open">Scan a roll or open a raw.</EmptyCard>
  <EmptyCard v-else-if="!n" title="No frames yet">Place them in <b>Frames</b>.</EmptyCard>

  <Card v-else ruled class="mb-0!">
    <template #title>Adjust {{ n }} frames</template>
    <template #tools>
      <div class="flex flex-wrap items-center gap-3 text-body">
        <div role="group" aria-label="View" class="flex border-2 border-ink">
          <button v-for="v in VIEWS" :key="v" type="button" :aria-pressed="view === v" @click="view = v"
                  :class="['min-h-9 min-w-11 cursor-pointer border-r-2 border-ink px-3 font-mono text-small font-bold uppercase last:border-r-0',
                           view === v ? 'bg-ink text-surface' : 'bg-surface text-ink hover:bg-paper']">{{ v }}</button>
        </div>
        <Btn variant="ghost" @click="selectAll">Select all</Btn>
        <Btn :disabled="exporting || preparing" @click="exportFrames">Export {{ n }} frames</Btn>
      </div>
    </template>

    <div class="flex items-start gap-4">
      <!-- the frames, fitted to the window -->
      <div ref="area" class="flex min-w-0 flex-1 flex-col gap-2 overflow-hidden border-2 border-ink bg-ink p-2.5" :style="{ height: box.h + 'px' }">
        <div class="relative flex min-h-0 flex-1 items-center justify-center gap-2.5">
          <button v-if="view === '1'" type="button" aria-label="Previous frame" :class="btnCls + ' border-surface! bg-ink! text-surface hover:bg-ink!'" @click="go(-1)">
            <svg class="size-5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" aria-hidden="true"><path d="m15 6-6 6 6 6"/></svg>
          </button>
          <div class="grid content-center justify-center gap-2" :style="{ gridTemplateColumns: `repeat(${grid.c}, ${grid.cw}px)`, gridAutoRows: grid.ch + 'px' }">
            <FrameButton v-for="i in visible" :key="i" class="cursor-pointer" :ratio="ratios[i]" :selected="selSet.has(i)" :aria-label="`Frame ${i + 1}`" :aria-pressed="selSet.has(i)"
                         @click="pick(i, $event)" @dblclick="pick(i); view = '1'">
              <LatestImg v-if="showImgs" :src="src(i, px, !(view === '1' && original))" :alt="`Frame ${i + 1}`" class="absolute inset-0 size-full object-contain" @ratio="ratios[i] = $event" />
              <span :class="['absolute top-1 left-1 border border-black px-1.5 font-mono text-tiny font-bold', selSet.has(i) ? 'bg-danger text-white' : 'bg-accent text-black']">{{ i + 1 }}</span>
              <span v-if="edited(roll.crops[i]?.e, !!extEngine)" class="absolute top-1 right-1 size-2.5 border border-black bg-accent" title="Adjusted"></span>
            </FrameButton>
          </div>
          <button v-if="view === '1'" type="button" aria-label="Next frame" :class="btnCls + ' border-surface! bg-ink! text-surface hover:bg-ink!'" @click="go(1)">
            <svg class="size-5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" aria-hidden="true"><path d="m9 6 6 6-6 6"/></svg>
          </button>
          <div v-if="preparing" class="absolute inset-0 z-10 grid place-items-center bg-ink/60" role="status">
            <span class="flex flex-col items-center gap-3 font-mono text-small font-bold text-surface">
              <span class="size-10 animate-spin rounded-full border-4 border-surface/30 border-t-accent" aria-hidden="true"></span>
              Processing the roll
            </span>
          </div>
          <button v-if="view === '1'" type="button" class="absolute right-0 bottom-0 min-h-10 cursor-pointer border-2 border-ink bg-surface px-3.5 font-mono text-small font-bold select-none"
                  @pointerdown="original = true" @pointerup="original = false" @pointerleave="original = false" @blur="original = false">Hold: original</button>
        </div>
        <!-- the roll under the page views -->
        <div v-if="view !== 'roll'" ref="strip" class="flex shrink-0 gap-1.5 overflow-x-auto [scrollbar-color:var(--color-muted)_transparent] [scrollbar-width:thin]" :style="{ height: STRIP - GAP + 'px' }" aria-label="Roll">
          <div v-for="(_, i) in roll.crops" :key="i" class="grid aspect-[3/2] h-full shrink-0">
          <FrameButton class="cursor-pointer" :ratio="stripRatios[i]" :selected="selSet.has(i)" :aria-label="`Frame ${i + 1}`" @click="pick(i, $event)">
            <LatestImg v-if="showImgs" lazy :src="stripUrls[i] ?? ''" class="absolute inset-0 size-full object-contain" @ratio="stripRatios[i] = $event" />
            <span :class="['absolute top-0.5 left-0.5 border border-black px-1 font-mono text-tiny font-bold', selSet.has(i) ? 'bg-danger text-white' : 'bg-accent text-black']">{{ i + 1 }}</span>
          </FrameButton>
          </div>
        </div>
      </div>

      <!-- the right column: the roll's settings, then the frame's controls;
           together as tall as the frames, so the bottom bar is never covered -->
      <div class="flex w-80 shrink-0 flex-col gap-2" :style="{ height: box.h + 'px' }">
        <!-- for the whole roll -->
        <div class="flex shrink-0 flex-wrap items-center justify-between gap-x-3 gap-y-1 border-2 border-ink bg-paper px-3 py-1.5 text-body">
          <!-- one row each, name left, control right (the menus one width, so they line up): Colour, the engine's
               own options (PSI 3's Premium colour, a registered engine's choices and tick boxes), Digital ICE, Sharpen -->
          <label v-if="!isSlide && engines.length" class="flex w-full items-center justify-between gap-2 font-mono font-semibold">
            <span class="flex items-center gap-1.5">Colour
              <InfoTip :tip="engineTip" label="About colour engine" place="left" />
            </span>
            <select class="h-8" v-model="engineChoice" aria-label="Colour engine" :disabled="exporting" :class="selCls">
              <option v-for="e in pickable" :key="e.id" :value="e.id">{{ e.name }}</option>
              <option v-for="e in extEngines" :key="EXT + e.id" :value="EXT + e.id">{{ e.name }}</option>
            </select>
          </label>
          <span v-if="!isSlide && hasPremium && engineChoice === 'psi3'" class="flex w-full items-center gap-1.5">
            <label class="inline-flex cursor-pointer items-center gap-1.5 whitespace-nowrap font-mono font-semibold">
              <input v-model="premium" type="checkbox" :disabled="exporting"> Premium colour</label>
            <InfoTip :tip="premiumTip" label="About Premium colour" place="left" />
          </span>
          <label v-for="c in extChoices" :key="c.id" class="flex w-full items-center justify-between gap-2 font-mono font-semibold">
            <span class="flex items-center gap-1.5">{{ c.name }}
              <InfoTip v-if="c.about" :tip="c.about" :label="`About ${c.name}`" place="left" />
            </span>
            <select class="h-8" :value="choiceOf(c.k)" :aria-label="c.name" :disabled="exporting" :class="selCls"
                    @change="setChoice(c.k, Number(($event.target as HTMLSelectElement).value))">
              <option v-for="[v, label] in c.options" :key="v" :value="v">{{ label }}</option>
            </select>
          </label>
          <span v-for="c in extChecks" :key="c.id" class="flex w-full items-center gap-1.5">
            <label class="inline-flex cursor-pointer items-center gap-1.5 whitespace-nowrap font-mono font-semibold">
              <input type="checkbox" :checked="choiceOf(c.k) === c.on" :disabled="exporting"
                     @change="setChoice(c.k, ($event.target as HTMLInputElement).checked ? c.on : c.off)"> {{ c.name }}</label>
            <InfoTip v-if="c.about" :tip="c.about" :label="`About ${c.name}`" place="left" />
          </span>
          <label :title="iceOk ? undefined : iceOff"
                 :class="['flex w-full items-center gap-1.5 whitespace-nowrap font-mono font-semibold', iceOk ? 'cursor-pointer' : 'cursor-not-allowed opacity-45']">
            <input type="checkbox" :checked="ice && iceOk" :disabled="!iceOk"
                   @change="ice = ($event.target as HTMLInputElement).checked"> Digital ICE</label>
          <label class="flex w-full items-center justify-between gap-2 font-mono font-semibold">Sharpen
            <select class="h-8" v-model="sharpen" aria-label="Sharpening" :disabled="!adjustable" :class="selCls">
              <option value="off">Off</option>
              <option value="low">Low</option>
              <option value="medium">Medium</option>
              <option value="high">High</option>
            </select>
          </label>
        </div>
      <aside aria-label="Adjustments" class="grid min-h-0 flex-1 content-start overflow-y-auto border-2 border-ink bg-paper p-2.5 [scrollbar-color:var(--color-muted)_transparent] [scrollbar-width:thin]"
             :style="{ gridTemplateRows: `auto repeat(${rows.length}, minmax(1.1rem, 2.25rem)) auto`, rowGap: 'clamp(2px, 0.9vh, 10px)' }">
        <div class="flex items-center justify-between">
          <span class="flex items-center gap-2">
            <h3 class="font-display text-heading font-bold uppercase">{{ panelTitle }}</h3>
            <InfoTip v-if="!adjustable" label="Why colour is off" place="below"
                     tip="Colour and sharpening need the scanner's saved settings, which this roll has none of. Turn and flip still work." />
          </span>
          <Btn variant="ghost" class="px-2.5! py-1! text-small!" @click="reset">Reset</Btn>
        </div>
        <div v-for="r in rows" :key="r.key" :aria-disabled="!adjustable"
             :class="['grid min-h-0 grid-cols-[5.5rem_2.5rem_minmax(0,1fr)_2.5rem_2.25rem] items-stretch gap-1.5 font-mono text-small', !adjustable && 'pointer-events-none opacity-40']">
          <span class="self-center font-bold">{{ r.name }}</span>
          <button type="button" :aria-label="r.less" :title="r.less" class="grid cursor-pointer place-items-center border-2 border-ink bg-surface hover:bg-paper active:translate-y-px" :disabled="!adjustable" @click="step(r, -1)">
            <svg class="size-4" viewBox="0 0 12 12" aria-hidden="true"><path d="M1 2.5h10L6 10.5z" :fill="r.lo ?? 'currentColor'" stroke="#141414" stroke-width="1" stroke-linejoin="round"/></svg>
          </button>
          <!-- click or drag to set, arrows to step, double-click for 0 -->
          <div role="slider" :tabindex="adjustable ? 0 : -1" :aria-label="r.name" :aria-valuemin="-r.max" :aria-valuemax="r.max"
               :aria-valuenow="r.v ?? undefined" :aria-valuetext="r.text"
               class="relative cursor-pointer touch-none outline-none focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
               @pointerdown="slideStart(r, $event)" @pointermove="slideMove(r, $event)" @pointerup="slideEnd" @pointercancel="slideEnd"
               @keydown="slideKey(r, $event)" @dblclick="setTo(r, 0)">
            <div class="pointer-events-none absolute inset-x-0 top-1/2 h-2.5 -translate-y-1/2 border-2 border-ink bg-surface">
              <span class="absolute -inset-y-1 left-1/2 w-0.5 bg-muted"></span>
              <span :class="['absolute -inset-y-1.5 -ml-1 w-2 border border-ink', r.v == null ? 'bg-muted' : 'bg-ink']" :style="{ left: r.pos + '%' }"></span>
            </div>
          </div>
          <button type="button" :aria-label="r.more" :title="r.more" class="grid cursor-pointer place-items-center border-2 border-ink bg-surface hover:bg-paper active:translate-y-px" :disabled="!adjustable" @click="step(r, 1)">
            <svg class="size-4" viewBox="0 0 12 12" aria-hidden="true"><path d="M6 1.5l5 8H1z" :fill="r.hi ?? 'currentColor'" stroke="#141414" stroke-width="1" stroke-linejoin="round"/></svg>
          </button>
          <span class="self-center text-right font-bold">{{ r.text }}</span>
        </div>
        <div class="flex gap-2 border-t-2 border-ink pt-2">
          <button type="button" aria-label="Rotate left" title="Rotate left" :class="toolCls" @click="turn(-90)">
            <svg class="size-[clamp(0.875rem,2.6vh,1.25rem)]" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M3 12a9 9 0 1 0 3-6.7"/><path d="M3 4v5h5"/></svg>
          </button>
          <button type="button" aria-label="Rotate right" title="Rotate right" :class="toolCls" @click="turn(90)">
            <svg class="size-[clamp(0.875rem,2.6vh,1.25rem)]" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M21 12a9 9 0 1 1-3-6.7"/><path d="M21 4v5h-5"/></svg>
          </button>
          <button type="button" aria-label="Flip horizontal" title="Flip horizontal" :class="toolCls" @click="flipH">
            <svg class="size-[clamp(0.875rem,2.6vh,1.25rem)]" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M12 3v18"/><path d="M8 7 3 12l5 5"/><path d="m16 7 5 5-5 5"/></svg>
          </button>
          <button type="button" aria-label="Flip vertical" title="Flip vertical" :class="toolCls" @click="flipV">
            <svg class="size-[clamp(0.875rem,2.6vh,1.25rem)]" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M3 12h18"/><path d="M7 8l5-5 5 5"/><path d="m7 16 5 5 5-5"/></svg>
          </button>
        </div>
      </aside>
      </div>
    </div>

    <!-- one line for the keys, progress and errors, so nothing moves -->
    <div class="mt-2 flex h-7 items-center gap-3 overflow-hidden font-mono text-small">
      <Btn variant="ghost" class="mr-auto shrink-0 px-2.5! py-0.5! text-small!" title="Keyboard shortcuts (?)" @click="showKeys = true">
        <span class="inline-flex items-center gap-1.5">
          <svg class="size-4" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><rect x="2" y="6" width="20" height="12" rx="1"/><path d="M6 10h.01M10 10h.01M14 10h.01M18 10h.01M7 14h10"/></svg>
          Keyboard shortcuts
        </span>
      </Btn>
      <template v-if="status.busy">
        <progress v-if="status.value == null" class="w-48"></progress>
        <progress v-else :value="status.value" max="1" class="w-48"></progress>
      </template>
      <span :class="['truncate', status.error ? 'font-semibold text-danger' : 'text-muted']">{{ status.label }}</span>
      <Btn v-if="prepFailed && !preparing" variant="ghost" class="shrink-0 px-2.5! py-0.5! text-small!" @click="openPreviews">Retry</Btn>
    </div>
    <KeyOverlay v-if="showKeys" :groups="KEY_GROUPS" @close="showKeys = false" />
  </Card>
</template>
