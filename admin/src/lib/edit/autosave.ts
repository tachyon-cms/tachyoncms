// Autosave (D15): after a change, wait `intervalMs` of quiet, then save. One save in flight at
// a time; changes made during it get one more save after it. A failed save isn't tried again
// until the next change or `flush` (Try again, or leaving): a dropped connection would
// otherwise be hit every interval.

export type Autosaver = {
  /** A change the editor made: (re)starts the wait. */
  poke(): void;
  /** Saves now what's waiting, and waits for what's in flight. Never throws. */
  flush(): Promise<void>;
  stop(): void;
};

export function autosaver(form: { readonly dirty: boolean }, intervalMs: number, send: () => Promise<void>): Autosaver {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let running: Promise<void> | null = null;
  let again = false;
  let stopped = false;

  function go(): Promise<void> {
    if (running) {
      again = true;
      return running;
    }
    running = (async () => {
      try {
        do {
          again = false;
          if (stopped || !form.dirty) break;
          await send();
        } while (again);
      } catch {
        // `send` says what failed; what was queued waits for the next change.
      } finally {
        running = null;
      }
    })();
    return running;
  }

  return {
    poke() {
      if (stopped) return;
      clearTimeout(timer);
      timer = setTimeout(() => {
        timer = undefined;
        void go();
      }, intervalMs);
    },
    async flush() {
      clearTimeout(timer);
      timer = undefined;
      if (running || form.dirty) await go();
    },
    stop() {
      stopped = true;
      clearTimeout(timer);
    },
  };
}
