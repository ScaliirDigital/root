import type { Clock, FileSystem, StoreDeps } from '../store.ts';

type FakeFileSystem = FileSystem & {
  files: Map<string, string>;
  failOnce: (
    op: 'read' | 'write' | 'remove' | 'mkdir' | 'removeDir',
    match?: string,
  ) => void;
};

function createFakeFileSystem(): FakeFileSystem {
  const files = new Map<string, string>();
  const failures: { op: string; match?: string }[] = [];

  const checkFail = (op: string, path: string) => {
    const idx = failures.findIndex(
      (f) => f.op === op && (f.match === undefined || path.includes(f.match)),
    );
    if (idx >= 0) {
      failures.splice(idx, 1);
      throw new Error(`fake ${op} failure on ${path}`);
    }
  };

  return {
    files,
    failOnce(op, match) {
      failures.push({ op, match });
    },
    async read(path) {
      checkFail('read', path);
      return files.get(path);
    },
    async write(path, data) {
      checkFail('write', path);
      files.set(path, data);
    },
    async remove(path) {
      checkFail('remove', path);
      files.delete(path);
    },
    async exists(path) {
      return files.has(path);
    },
    async list(path) {
      const prefix = `${path}/`;
      return [...files]
        .filter(([file]) => file.startsWith(prefix))
        .map(([file, data]) => ({
          name: file.slice(prefix.length),
          size: Buffer.byteLength(data),
        }));
    },
    async mkdir(path) {
      checkFail('mkdir', path);
    },
    async removeDir(path) {
      checkFail('removeDir', path);
      const prefix = path.endsWith('/') ? path : `${path}/`;
      for (const f of [...files.keys()]) {
        if (f === path || f.startsWith(prefix)) files.delete(f);
      }
    },
  };
}

type FakeClock = Clock & {
  advance: (ms: number) => void;
  pendingTimers: () => number;
};

type FakeTimer = { dueAt: number; fn: () => void; cleared: boolean };

function createFakeClock(initialNow = 1_000_000): FakeClock {
  let now = initialNow;
  const timers: FakeTimer[] = [];

  return {
    now: () => now,
    setTimeout(fn, ms) {
      const timer: FakeTimer = { dueAt: now + ms, fn, cleared: false };
      timers.push(timer);
      return {
        clear() {
          timer.cleared = true;
        },
      };
    },
    advance(ms) {
      const target = now + ms;
      while (true) {
        const due = timers
          .filter((t) => !t.cleared && t.dueAt <= target)
          .sort((a, b) => a.dueAt - b.dueAt)[0];
        if (!due) break;
        now = due.dueAt;
        due.cleared = true;
        due.fn();
      }
      now = target;
    },
    pendingTimers() {
      return timers.filter((t) => !t.cleared).length;
    },
  };
}

type FakeDeps = StoreDeps & { fs: FakeFileSystem; clock: FakeClock };

export function fakeDeps(initialNow?: number): FakeDeps {
  return {
    fs: createFakeFileSystem(),
    clock: createFakeClock(initialNow),
    hash: (k) => `h_${k}`,
  };
}

export const BUILD_ID = 'b1';
export const CACHE_DIR = '/cache';
