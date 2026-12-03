// @vitest-environment happy-dom
import { describe, expect, it, vi } from 'vitest';
import { asBytes, copyText, wsTransport } from './transport';

class FakeSocket {
  static last: FakeSocket;
  readyState = 0;
  sent: string[] = [];
  onopen: (() => void) | null = null;
  binaryType = 'blob';
  onmessage: ((e: { data: string | ArrayBuffer }) => void) | null = null;
  onclose: (() => void) | null = null;
  constructor() { FakeSocket.last = this; }
  send(s: string) { this.sent.push(s); }
  open() { this.readyState = 1; this.onopen?.(); }
  reply(obj: unknown) { this.onmessage?.({ data: JSON.stringify(obj) }); }
  /** A bytes reply's binary frame: the id (u32, little-endian), then the bytes. */
  replyBytes(id: number, bytes: number[]) {
    const frame = new Uint8Array(4 + bytes.length);
    new DataView(frame.buffer).setUint32(0, id, true);
    frame.set(bytes, 4);
    this.onmessage?.({ data: frame.buffer });
  }
}

describe('wsTransport', () => {
  it('a bytes reply arrives as a binary frame: its id, then the bytes, handed over without a copy', async () => {
    const t = wsTransport('ws://x', () => new FakeSocket() as unknown as WebSocket);
    const s = FakeSocket.last;
    expect(s.binaryType).toBe('arraybuffer');
    s.open();
    const side = { kind: 'object', oid: 'a'.repeat(40) } as const;
    const bytes = t.call({ method: 'blobBytes', params: { repo: 1, path: 'shot.png', side } });
    const json = t.call({ method: 'launchRepo' });
    s.replyBytes(70000, [0]); // no such call: dropped
    s.reply({ id: 2, ok: null });
    s.replyBytes(1, [0x89, 0x50, 0x4e, 0x47, 0]);
    const got = asBytes(await bytes);
    expect([...got]).toEqual([0x89, 0x50, 0x4e, 0x47, 0]);
    expect(got.byteOffset).toBe(4);
    await expect(json).resolves.toBeNull();
  });
  it('asBytes takes an ArrayBuffer or a Uint8Array', () => {
    expect([...asBytes(new Uint8Array([1, 2]).buffer)]).toEqual([1, 2]);
    const view = new Uint8Array([3, 4]);
    expect(asBytes(view)).toBe(view);
    expect(() => asBytes({ ok: 1 })).toThrow();
  });
  it('queues until open, correlates replies by id, rejects errors', async () => {
    const t = wsTransport('ws://x', () => new FakeSocket() as unknown as WebSocket);
    const a = t.call({ method: 'launchRepo' });
    const b = t.call({ method: 'commandLog' });
    const s = FakeSocket.last;
    expect(s.sent).toHaveLength(0);
    s.open();
    expect(s.sent.map((m) => JSON.parse(m).id)).toEqual([1, 2]);
    s.reply({ id: 2, ok: [] });
    s.reply({ id: 1, err: { kind: 'Other', message: 'boom', commandId: null, stderr: null } });
    await expect(b).resolves.toEqual([]);
    await expect(a).rejects.toMatchObject({ message: 'boom' });
  });
  it('closing the socket rejects pending calls with proper error', async () => {
    const t = wsTransport('ws://x', () => new FakeSocket() as unknown as WebSocket);
    const a = t.call({ method: 'launchRepo' });
    const b = t.call({ method: 'commandLog' });
    const s = FakeSocket.last;
    s.open();
    s.readyState = 2; // CLOSING
    s.onclose?.();
    await expect(a).rejects.toEqual({ kind: 'Io', message: 'harness connection closed', commandId: null, stderr: null });
    await expect(b).rejects.toEqual({ kind: 'Io', message: 'harness connection closed', commandId: null, stderr: null });
  });
  it('call made after socket closes rejects immediately', async () => {
    const t = wsTransport('ws://x', () => new FakeSocket() as unknown as WebSocket);
    const s = FakeSocket.last;
    s.open();
    s.readyState = 3; // CLOSED
    const c = t.call({ method: 'launchRepo' });
    await expect(c).rejects.toEqual({ kind: 'Io', message: 'harness connection closed', commandId: null, stderr: null });
  });
  it('onClosed callback is called when socket closes', async () => {
    let called = false;
    wsTransport('ws://x', () => new FakeSocket() as unknown as WebSocket, () => { called = true; });
    const s = FakeSocket.last;
    s.open();
    s.readyState = 3; // CLOSED
    s.onclose?.();
    expect(called).toBe(true);
  });
  it('sends messages immediately when socket is already open', async () => {
    const t = wsTransport('ws://x', () => new FakeSocket() as unknown as WebSocket);
    const s = FakeSocket.last;
    s.open();
    const p = t.call({ method: 'launchRepo' });
    expect(s.sent).toHaveLength(1);
    s.reply({ id: 1, ok: 'result' });
    await expect(p).resolves.toBe('result');
  });
  it('routes event frames to subscribers, not to pending calls', async () => {
    const t = wsTransport('ws://x', () => new FakeSocket() as unknown as WebSocket);
    const seen: unknown[] = [];
    const off = t.subscribe((ev) => seen.push(ev));
    const call = t.call({ method: 'commandLog' });
    const s = FakeSocket.last;
    s.open();
    s.reply({ event: { type: 'refsUpdated', repo: 3 } });
    s.reply({ id: 1, ok: [] });
    await expect(call).resolves.toEqual([]);
    expect(seen).toEqual([{ type: 'refsUpdated', repo: 3 }]);
    off();
    s.reply({ event: { type: 'refsUpdated', repo: 4 } });
    expect(seen).toHaveLength(1);
  });
  it('a subscriber that throws is logged and the others still get the event', () => {
    const error = vi.spyOn(console, 'error').mockImplementation(() => {});
    const t = wsTransport('ws://x', () => new FakeSocket() as unknown as WebSocket);
    const seen: unknown[] = [];
    t.subscribe(() => { throw new Error('bad subscriber'); });
    t.subscribe((ev) => seen.push(ev));
    FakeSocket.last.open();
    FakeSocket.last.reply({ event: { type: 'refsUpdated', repo: 3 } });
    expect(seen).toEqual([{ type: 'refsUpdated', repo: 3 }]);
    expect(error).toHaveBeenCalled();
    error.mockRestore();
  });
});

describe('copyText', () => {
  const clip = (impl: (t: string) => Promise<void>) => {
    const writeText = vi.fn(impl);
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    return writeText;
  };

  it("writes to the browser's clipboard", async () => {
    const writeText = clip(async () => {});
    await copyText('abc');
    expect(writeText).toHaveBeenCalledWith('abc');
  });

  it('a refusal is the error', async () => {
    clip(async () => { throw new Error('NotAllowedError'); });
    await expect(copyText('abc')).rejects.toThrow('NotAllowedError');
  });
});
