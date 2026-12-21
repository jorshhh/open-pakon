// Talking to the local service (rust/crates/pakon-web): JSON posts and the
// event streams long jobs report on.

// POST `body` as JSON (none: an empty object); resolves to the Response.
export function postJSON(url: string, body: unknown = {}, init: RequestInit = {}): Promise<Response> {
  return fetch(url, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
    ...init,
  });
}

// The message a refused request's answer `d` carries (`error`, or `detail` for a
// missing field), else `fallback`.
export const errorOf = (d: any, fallback: string): string => d?.error || d?.detail || fallback;

// POST `body` and read the JSON answer: `data` when the request worked, else the
// `error` to show (`fallback` when the answer has none).
export async function post(url: string, body: unknown, fallback: string): Promise<{ data: any; error: string | null }> {
  const resp = await postJSON(url, body);
  const d = await resp.json().catch(() => ({}));
  return resp.ok ? { data: d, error: null } : { data: null, error: errorOf(d, fallback) };
}

// One event of a job's stream: `type` is log, progress, done, error, or a
// job's own (order, feed); the rest depends on it.
export interface StreamEvent {
  type: string;
  message?: string;
  [key: string]: any;
}

// POST `body` and read the server-sent events until the job ends. A request
// refused before the stream starts (400 etc.) or a dropped connection arrives
// as one error event so callers never hang in a busy state.
export async function postSSE(url: string, body: unknown, onEvent: (ev: StreamEvent) => void): Promise<void> {
  const emit = (part: string) => {
    const line = part.trim();
    if (line.startsWith('data: ')) {
      try { onEvent(JSON.parse(line.slice(6))); } catch { /* a partial or foreign line */ }
    }
  };
  try {
    const resp = await postJSON(url, body);
    if (!resp.ok || !resp.body) {
      const d = await resp.json().catch(() => ({}));
      onEvent({ type: 'error', message: errorOf(d, `${resp.status} ${resp.statusText}`) });
      return;
    }
    const reader = resp.body.getReader();
    const dec = new TextDecoder();
    let buf = '';
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      buf += dec.decode(value, { stream: true });
      const parts = buf.split('\n\n');
      buf = parts.pop() ?? '';
      for (const part of parts) emit(part);
    }
    buf += dec.decode();
    if (buf.trim()) emit(buf);
  } catch (e) {
    const message = e instanceof Error ? e.message : String(e);
    onEvent({ type: 'error', message: message || 'Connection to the local service was lost' });
  }
}

// GET JSON.
export const getJSON = <T = any>(url: string): Promise<T> => fetch(url).then(r => r.json());

// localStorage that never throws (private windows, blocked storage).
export const store = {
  get(key: string): string | null { try { return localStorage.getItem(key); } catch { return null; } },
  set(key: string, value: string) { try { localStorage.setItem(key, value); } catch { /* not kept */ } },
};

// Page switches and page errors go to the local service, which sends them
// only when the user agreed (and never from a checkout).
export function report(kind: 'page' | 'error', body: unknown) {
  postJSON('/api/telemetry/' + kind, body, { keepalive: true }).catch(() => {});
}
