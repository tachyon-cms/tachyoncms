import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { autosaver } from "./autosave.ts";

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

const dirty = { dirty: true };

test("waits interval after the last change", async () => {
  const send = vi.fn(async () => {});
  const a = autosaver(dirty, 2000, send);
  a.poke();
  await vi.advanceTimersByTimeAsync(1500);
  a.poke();
  await vi.advanceTimersByTimeAsync(1999);
  expect(send).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(1);
  expect(send).toHaveBeenCalledOnce();
});

test("nothing changed, nothing sent", async () => {
  const send = vi.fn(async () => {});
  const a = autosaver({ dirty: false }, 2000, send);
  a.poke();
  await vi.advanceTimersByTimeAsync(10_000);
  await a.flush();
  expect(send).not.toHaveBeenCalled();
});

test("one in flight, one queued", async () => {
  let land = () => {};
  const send = vi.fn(() => new Promise<void>((r) => (land = r)));
  const a = autosaver(dirty, 100, send);
  a.poke();
  await vi.advanceTimersByTimeAsync(100);
  expect(send).toHaveBeenCalledTimes(1);
  // Three more changes while the first is on its way: one more save, after it.
  for (let i = 0; i < 3; i++) {
    a.poke();
    await vi.advanceTimersByTimeAsync(100);
  }
  expect(send).toHaveBeenCalledTimes(1);
  land();
  await vi.advanceTimersByTimeAsync(0);
  expect(send).toHaveBeenCalledTimes(2);
  land();
  await vi.advanceTimersByTimeAsync(10_000);
  expect(send).toHaveBeenCalledTimes(2);
});

test("a failed autosave doesn't retry by itself", async () => {
  const send = vi.fn(async () => {
    throw new Error("offline");
  });
  const a = autosaver(dirty, 100, send);
  a.poke();
  await vi.advanceTimersByTimeAsync(60_000);
  expect(send).toHaveBeenCalledOnce();
  // The next change tries again; so does flush (Try again).
  await a.flush();
  expect(send).toHaveBeenCalledTimes(2);
});

test("leaving flushes a pending autosave first", async () => {
  const send = vi.fn(async () => {});
  const a = autosaver(dirty, 2000, send);
  a.poke();
  await a.flush();
  expect(send).toHaveBeenCalledOnce();
  await vi.advanceTimersByTimeAsync(10_000);
  expect(send).toHaveBeenCalledOnce();
});

test("flush waits for the one in flight", async () => {
  let land = () => {};
  const send = vi.fn(() => new Promise<void>((r) => (land = r)));
  const a = autosaver(dirty, 100, send);
  a.poke();
  await vi.advanceTimersByTimeAsync(100);
  let done = false;
  void a.flush().then(() => (done = true));
  await vi.advanceTimersByTimeAsync(0);
  expect(done).toBe(false);
  land();
  await vi.advanceTimersByTimeAsync(0);
  land();
  await vi.advanceTimersByTimeAsync(0);
  expect(done).toBe(true);
});

test("stop ends it", async () => {
  const send = vi.fn(async () => {});
  const a = autosaver(dirty, 100, send);
  a.poke();
  a.stop();
  await vi.advanceTimersByTimeAsync(1000);
  expect(send).not.toHaveBeenCalled();
});
