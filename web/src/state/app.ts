// The page around the spaces: which one is shown, the scanner's status,
// messages, the order and the folder browser, and what the browser
// remembers.
import { reactive, ref, watch, type Ref } from 'vue';
import { post, report, store } from '../api';

export type Space = 'home' | 'scan' | 'process' | 'frames' | 'adjust' | 'export' | 'settings';

// A host path's folder and file name, '/' or '\\' (Windows) separated.
export function splitPath(path: string): { dir: string; name: string } {
  const cut = Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\'));
  return { dir: cut < 0 ? '' : path.slice(0, cut), name: path.slice(cut + 1) };
}
export interface Msg { text: string; kind?: 'ok' | 'err'; title?: string }
export const msg = (text = '', kind?: Msg['kind'], title?: string): Msg => ({ text, kind, title });

export interface Telemetry { available: boolean; asked: boolean; usage: boolean; crashes: boolean }
export interface Update { latest: string; current: string; install?: boolean; url?: string; os?: 'macos' | 'windows' | 'linux' }
// A colour engine a program registered (pakon_roll::engine), with its own controls: per-frame sliders
// (clicks of -max..max, each `unit` of the value), per-roll choices (value, label; value 0 the default) and
// per-roll tick boxes (value `on` ticked, `off` not; one of them 0, the default); a hidden one keeps its slot.
export type EngineControl = { id: string; name: string; about: string } & (
  | { slider: { max: number; unit: number; less: string; more: string } }
  | { choice: { options: [number, string][] } }
  | { check: { on: number; off: number } }
  | { hidden: Record<string, never> }   // retired: not shown, keeps its slot, always 0
);
export interface ExtEngine { id: string; name: string; about?: string; controls?: EngineControl[] }

export interface Status {
  state: 'warm' | 'cold' | 'disconnected' | 'unknown' | string;
  state_error?: string;
  eeprom?: string | null;
  eeprom_unit?: { model?: string; serial?: number; error?: string } | null;
  // the open roll's colour matrices: from its scan, else its unit's archive; `missing`: its unit's archive is not here, another unit's stands in
  roll_eeprom?: { path: string; archive: string | null; serial?: number | null; why: string; from_scan: boolean; missing: boolean } | null;
  work_dir?: string;
  next_order?: string;
  native_picker?: boolean;
  engines?: ExtEngine[];  // colour engines a program registered, besides the built-in path
  update?: Update | null;
  telemetry?: Telemetry;
  low_memory?: boolean;
  logs?: boolean;
  foreign_firmware?: boolean | null;
  version?: string;
}

export const app = reactive({
  space: 'home' as Space,
  busy: {} as Partial<Record<Space, boolean>>,
  status: null as Status | null,
  statusFailed: false,
  updateLater: false,
  scanMsg: msg(),
});

// The order the next scan goes into: '' = the counter's next number (#95).
export const order = reactive({ custom: '' });

// The page's folder browser (a plain browser; the app window has the system's).
export const browse = reactive({ open: false, raws: false, planar: false });

export function showSpace(name: Space) { app.space = name; }
export function setBusy(name: Space, on: boolean) { app.busy[name] = on; }

// every space shown, the first one included
watch(() => app.space, (name, prev) => { if (name !== prev) report('page', { page: name }); }, { immediate: true });

// ── Status, every 2 s ────────────────────────────────────────────────────
let polling = false;
let lastStatusText = '';
export async function pollStatus() {
  if (polling || document.hidden) return;
  polling = true;
  try {
    const r = await fetch('/api/status');
    if (!r.ok) throw new Error(String(r.status));
    const text = await r.text();
    if (text !== lastStatusText) {
      lastStatusText = text;
      app.status = JSON.parse(text) as Status;
    }
    app.statusFailed = false;
  } catch {
    app.statusFailed = true;
  } finally {
    polling = false;
  }
}
export function startPolling() {
  pollStatus();
  setInterval(pollStatus, 2000);
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden) pollStatus();
  });
}

export async function useWorkDir(path: string): Promise<string | null> {
  const { data: d, error } = await post('/api/workdir', { path }, 'could not set the work folder');
  if (error) return error;
  lastStatusText = '';
  if (app.status) Object.assign(app.status, { work_dir: d.work_dir, next_order: d.next_order });
  return null;
}

// Remembered in this browser.
export function remembered<T extends string>(key: string, fallback: T, ok: readonly T[]): T {
  const v = store.get(key) as T | null;
  return v && ok.includes(v) ? v : fallback;
}

// A ref that starts as [remembered] and is remembered again when it changes.
export function rememberedRef<T extends string>(key: string, fallback: T, ok: readonly T[]): Ref<T> {
  const r = ref(remembered(key, fallback, ok)) as Ref<T>;
  watch(r, v => store.set(key, v));
  return r;
}
