import { recordCall } from '../debug/calls';
import type { AppEvent } from './gen/AppEvent';
import type { GbError } from './gen/GbError';
import type { Request } from './gen/Request';

export type EventHandler = (ev: AppEvent) => void;
export interface Transport {
  /** A JSON reply, or, for a request whose reply is bytes (`blobBytes`), those bytes: an
   * `ArrayBuffer` or a `Uint8Array` (`asBytes` takes either). */
  call(req: Request): Promise<unknown>;
  /** Backend events. Returns an unsubscribe function. */
  subscribe(h: EventHandler): () => void;
}

/** Hands `ev` to every handler; one that throws is logged and never starves the others. */
export function deliver(handlers: Iterable<EventHandler>, ev: AppEvent): void {
  for (const h of handlers) {
    try {
      h(ev);
    } catch (e) {
      console.error(`backend event ${ev.type}: a handler threw`, e);
    }
  }
}

interface Pending { resolve: (v: unknown) => void; reject: (e: unknown) => void }

/** A bytes reply as a `Uint8Array`, without copying it: the harness socket and the website demo give a `Uint8Array`. */
export function asBytes(reply: unknown): Uint8Array<ArrayBuffer> {
  if (reply instanceof ArrayBuffer) return new Uint8Array(reply);
  if (reply instanceof Uint8Array && reply.buffer instanceof ArrayBuffer) return reply as Uint8Array<ArrayBuffer>;
  throw new Error('expected bytes from the backend');
}

/** The harness socket: replies (`{id, ok|err}`, in any order) and event frames (`{event}`) as
 * text, and a bytes reply (`blobBytes`) as a binary frame: the request's id (u32, little-endian),
 * then the bytes. */
export function wsTransport(url: string, socketFactory: (url: string) => WebSocket = (u) => new WebSocket(u), onClosed?: () => void): Transport {
  let nextId = 1;
  const pending = new Map<number, Pending>();
  const handlers = new Set<EventHandler>();
  const queue: string[] = [];
  const socket = socketFactory(url);
  socket.binaryType = 'arraybuffer';
  const closeError: GbError = { kind: 'Io', message: 'harness connection closed', commandId: null, stderr: null };
  socket.onopen = () => { for (const m of queue.splice(0)) socket.send(m); };
  socket.onmessage = (e: MessageEvent) => {
    if (e.data instanceof ArrayBuffer) {
      if (e.data.byteLength < 4) return;
      const id = new DataView(e.data).getUint32(0, true);
      const p = pending.get(id);
      pending.delete(id);
      p?.resolve(new Uint8Array(e.data, 4));
      return;
    }
    try {
      const msg = JSON.parse(String(e.data)) as { id?: number; ok?: unknown; err?: unknown; event?: AppEvent };
      if (msg.event !== undefined) {
        deliver(handlers, msg.event);
        return;
      }
      const p = pending.get(msg.id as number);
      if (!p) return;
      pending.delete(msg.id as number);
      if ('err' in msg && msg.err !== undefined) p.reject(msg.err);
      else p.resolve(msg.ok);
    } catch {
      // Ignore malformed frames
    }
  };
  socket.onclose = () => {
    for (const p of pending.values()) p.reject(closeError);
    pending.clear();
    queue.splice(0);
    onClosed?.();
  };
  return {
    call(req) {
      const id = nextId++;
      const text = JSON.stringify({ id, req });
      return new Promise((resolve, reject) => {
        if (socket.readyState >= 2) {
          reject(closeError);
          return;
        }
        pending.set(id, { resolve, reject });
        if (socket.readyState === 1) socket.send(text);
        else queue.push(text);
      });
    },
    subscribe(h) {
      handlers.add(h);
      return () => { handlers.delete(h); };
    },
  };
}

/** `inner`, timing every call into the perf overlay's ring (T9, `debug/calls.ts`). */
export function timed(inner: Transport): Transport {
  return {
    call(req) {
      const t0 = performance.now();
      const done = (ok: boolean) => recordCall({ method: req.method, ms: performance.now() - t0, ok, at: Date.now() });
      return inner.call(req).then((v) => { done(true); return v; }, (e: unknown) => { done(false); throw e; });
    },
    subscribe: (h) => inner.subscribe(h),
  };
}

let override: Transport | null = null;

/** The website demo installs its in-browser backend (ui/src/demo/) here before the app starts. */
export function setTransportOverride(t: Transport): void {
  override = t;
}

export function createTransport(onClosed?: () => void): Transport {
  if (override) return timed(override);
  return timed(wsTransport(import.meta.env.VITE_GITVOLT_HARNESS ?? 'ws://127.0.0.1:7433/ws', undefined, onClosed));
}

/** Puts `text` on the system clipboard (the browser's own). */
export async function copyText(text: string): Promise<void> {
  await navigator.clipboard.writeText(text);
}

/** The system clipboard's text (Ctrl+V's go-to). */
export async function readClipboardText(): Promise<string> {
  return navigator.clipboard.readText();
}
