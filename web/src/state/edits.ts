// Adjust's edits on a frame, kept on its box (Crop.e) and sent with the
// export; the service saves them beside the raw with the boxes.

// In slider clicks (0 = none): colour pairs (+ = red / green / blue),
// density (+ = darker, a minilab's D), contrast, saturation; rot = degrees
// clockwise, then the flips. Sharpening is the roll's (Adjust's menu).
// x: a registered engine's own sliders, in its units (the service's `extra`, by the order of its controls).
export interface Edit { cr: number; mg: number; yb: number; dn: number; ct: number; sat: number; bk: number; wt: number; x: number[]; rot: number; fh: boolean; fv: boolean }
export const noEdit = (): Edit => ({ cr: 0, mg: 0, yb: 0, dn: 0, ct: 0, sat: 0, bk: 0, wt: 0, x: [], rot: 0, fh: false, fv: false });
export type EditJSON = Record<string, number | boolean | number[]>;

// TLX units per click (Config/ColorCorrection/defaults.ini): 25 for the
// colour offsets, brightness and contrast, saturation in its own −5..5
// steps, black and white points in 1 % steps. Density is TLX brightness the other way round.
const UNIT = { cr: 25, mg: 25, yb: 25, dn: -25, ct: 25, sat: 1, bk: 1, wt: 1 } as const;
const KEY = { cr: 'red', mg: 'green', yb: 'blue', dn: 'brightness', ct: 'contrast', sat: 'saturation', bk: 'black', wt: 'white' } as const;
export type Slider = keyof typeof UNIT;
const SLIDERS = Object.keys(UNIT) as Slider[];

// The edit as the service takes it (only what is set); `colour` false
// leaves out everything but the turn and flips, `ext` false leaves out
// a registered engine's sliders.
export function editJSON(e?: Edit, colour = true, ext = true): EditJSON {
  const out: EditJSON = {};
  if (!e) return out;
  if (colour) for (const k of SLIDERS) if (e[k]) out[KEY[k]] = Math.round(e[k] * UNIT[k]);
  if (colour && ext && e.x?.some(v => v)) out.extra = e.x.map(v => Math.round(v || 0));
  if (e.rot) out.rotate = e.rot;
  if (e.fh) out.flip_h = true;
  if (e.fv) out.flip_v = true;
  return out;
}

// An edit saved by the service, back in clicks.
export function editFrom(j?: EditJSON): Edit | undefined {
  if (!j || !Object.keys(j).length) return undefined;
  const e = noEdit();
  for (const k of SLIDERS) e[k] = Math.round(Number(j[KEY[k]] || 0) / UNIT[k]) || 0;
  if (Array.isArray(j.extra)) e.x = j.extra.map(v => Math.round(Number(v) || 0));
  e.rot = Number(j.rotate || 0);
  e.fh = !!j.flip_h;
  e.fv = !!j.flip_v;
  return e;
}

export const edited = (e?: Edit, ext = true) => !!e && Object.keys(editJSON(e, true, ext)).length > 0;

// Colour edits belong to the engine they were made with; turns and flips to the
// box. The colour part of an edit (undefined when none), and an edit's turns and
// flips with another colour part.
export function colourOf(e?: Edit): Edit | undefined {
  if (!e) return undefined;
  const c = { ...e, x: [...(e.x ?? [])], rot: 0, fh: false, fv: false };
  return edited(c) ? c : undefined;
}
export function withColour(e: Edit | undefined, c: Edit | undefined): Edit | undefined {
  const base = c ?? noEdit();
  const out = { ...base, x: [...(base.x ?? [])], rot: e?.rot ?? 0, fh: e?.fh ?? false, fv: e?.fv ?? false };
  return edited(out) ? out : undefined;
}
