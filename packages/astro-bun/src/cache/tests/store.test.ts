import { describe, expect, test } from 'bun:test';
import { existsSync, mkdirSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { CacheEntry } from '../../types.ts';
import { __test__, createCacheStore, defaultDeps } from '../store.ts';
import { BUILD_ID, CACHE_DIR, fakeDeps } from './fakes.ts';

function entry(size: number, overrides: Partial<CacheEntry> = {}): CacheEntry {
  return {
    body: new Uint8Array(size),
    headers: [],
    status: 200,
    cachedAt: 0,
    sMaxAge: 60,
    swr: 0,
    ...overrides,
  };
}

function tmpDir() {
  return join(
    tmpdir(),
    `store-test-${Date.now()}-${Math.random().toString(36).slice(2)}`,
  );
}

describe('Cache', () => {
  describe('order entries', () => {
    test('starts with an empty list', () => {
      const s = __test__.createListSentinel();
      expect(s.older).toBe(s);
      expect(s.newer).toBe(s);
    });

    test('inserts, moves and removes entries', () => {
      const head = __test__.createListSentinel();
      const tail = __test__.createListSentinel();
      head.newer = tail;
      tail.older = head;

      const a = __test__.createListEntry('a', entry(1), 1);
      const b = __test__.createListEntry('b', entry(1), 1);
      const c = __test__.createListEntry('c', entry(1), 1);

      // Use a helper that erases the union narrowing — we just want pointer equality.
      const same = (x: unknown, y: unknown) => Object.is(x, y);

      __test__.listInsertFront(head, a);
      __test__.listInsertFront(head, b);
      __test__.listInsertFront(head, c);
      // Order from head: c, b, a, tail
      expect(same(head.newer, c)).toBe(true);
      expect(same(c.newer, b)).toBe(true);
      expect(same(b.newer, a)).toBe(true);
      expect(same(a.newer, tail)).toBe(true);

      __test__.listMoveToFront(head, a);
      expect(same(head.newer, a)).toBe(true);
      expect(same(a.newer, c)).toBe(true);

      __test__.listDetach(b);
      expect(same(c.newer, tail)).toBe(true);
      expect(same(tail.older, c)).toBe(true);
    });
  });

  describe('encode entry', () => {
    test('restores the same entry after decoding', () => {
      const original: CacheEntry = {
        body: new Uint8Array([1, 2, 3, 255]),
        headers: [['x-test', 'value']],
        status: 200,
        cachedAt: 12345,
        sMaxAge: 60,
        swr: 30,
      };
      const decoded = __test__.decodeEntry(__test__.encodeEntry(original));
      expect(decoded.body).toEqual(original.body);
      expect(decoded.headers).toEqual(original.headers);
      expect(decoded.status).toBe(original.status);
      expect(decoded.cachedAt).toBe(original.cachedAt);
      expect(decoded.sMaxAge).toBe(original.sMaxAge);
      expect(decoded.swr).toBe(original.swr);
    });
  });

  describe('store entry', () => {
    test('returns a stored entry', async () => {
      const store = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        fakeDeps(),
      );
      await store.set('a', entry(100));
      const result = await store.get('a');
      expect(result?.body.byteLength).toBe(100);
      await store.destroy();
    });

    test('lists the stored keys', async () => {
      const store = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        fakeDeps(),
      );
      await store.set('a', entry(50));
      await store.set('b', entry(50));
      expect(store.keys.has('a')).toBe(true);
      expect(store.keys.has('b')).toBe(true);
      expect(store.keys.size).toBe(2);
      await store.destroy();
    });

    test('rejects an entry larger than the memory budget', async () => {
      const store = createCacheStore(
        {
          maxByteSize: 100,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        fakeDeps(),
      );
      await store.set('huge', entry(200));
      expect(await store.get('huge')).toBeUndefined();
      expect(store.keys.has('huge')).toBe(false);
      await store.destroy();
    });

    test('counts only the new size of a replaced entry', async () => {
      const store = createCacheStore(
        {
          maxByteSize: 200,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        fakeDeps(),
      );
      await store.set('a', entry(100));
      await store.set('a', entry(150)); // overwrite
      await store.set('b', entry(50));
      // Total = 150 + 50 = 200, both fit
      expect(await store.get('a')).toBeDefined();
      expect(await store.get('b')).toBeDefined();
      await store.destroy();
    });
  });

  describe('read entry', () => {
    test('returns nothing for a missing key', async () => {
      const store = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        fakeDeps(),
      );
      expect(await store.get('missing')).toBeUndefined();
      await store.destroy();
    });
  });

  describe('delete entry', () => {
    test('removes the entry from memory and disk', async () => {
      const deps = fakeDeps();
      const store = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store.set('a', entry(100));
      expect(
        deps.fs.files.has(`${CACHE_DIR}/${BUILD_ID}/entries/h_a.json`),
      ).toBe(true);
      await store.delete('a');
      expect(
        deps.fs.files.has(`${CACHE_DIR}/${BUILD_ID}/entries/h_a.json`),
      ).toBe(false);
      expect(await store.get('a')).toBeUndefined();
      await store.destroy();
    });

    test('ignores a missing key', async () => {
      const store = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        fakeDeps(),
      );
      await store.delete('never-set');
      await store.destroy();
    });
  });

  describe('evict entries', () => {
    test('keeps an evicted entry on disk', async () => {
      const deps = fakeDeps();
      const store = createCacheStore(
        {
          maxByteSize: 200,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store.set('a', entry(100));
      await store.set('b', entry(100));
      await store.set('c', entry(100)); // evicts 'a' from memory

      // 'a' still on disk
      expect(
        deps.fs.files.has(`${CACHE_DIR}/${BUILD_ID}/entries/h_a.json`),
      ).toBe(true);
      // 'a' still retrievable via disk fallback
      const a = await store.get('a');
      expect(a).toBeDefined();
      await store.destroy();
    });

    test('keeps a recently read entry in memory', async () => {
      const deps = fakeDeps();
      const store = createCacheStore(
        {
          maxByteSize: 200,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store.set('a', entry(100));
      await store.set('b', entry(100));
      await store.get('a'); // promote a → MRU
      await store.set('c', entry(100)); // evicts b (now LRU)

      // 'a' should still be there in memory after eviction
      // (verifiable via load-tracking the fake fs reads)
      const reads: string[] = [];
      const origRead = deps.fs.read.bind(deps.fs);
      deps.fs.read = async (p: string) => {
        reads.push(p);
        return origRead(p);
      };

      await store.get('a');
      // No disk read for 'a' — still in memory
      expect(reads.some((r) => r.includes('h_a.json'))).toBe(false);
      await store.destroy();
    });
  });

  describe('save index', () => {
    test('lists every stored entry', async () => {
      const deps = fakeDeps();
      const store = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store.set('a', entry(50));
      await store.set('b', entry(50));
      await store.save();

      const indexRaw = deps.fs.files.get(`${CACHE_DIR}/${BUILD_ID}/index.json`);
      expect(indexRaw).toBeDefined();
      const index = JSON.parse(indexRaw as string);
      expect(Object.keys(index)).toHaveLength(2);
      expect(index.h_a).toBe('a');
      expect(index.h_b).toBe('b');
      await store.destroy();
    });

    test('writes the index after a delay', async () => {
      const deps = fakeDeps();
      const store = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store.set('a', entry(50));
      // The disk write is fire-and-forget; flush microtasks so its `.then`
      // chain (which schedules the index timer) actually runs.
      await new Promise((r) => setImmediate(r));
      expect(deps.clock.pendingTimers()).toBeGreaterThan(0);

      deps.clock.advance(1000);
      // Yield so the index write promise (kicked off by the timer) resolves.
      await new Promise((r) => setImmediate(r));

      expect(deps.fs.files.has(`${CACHE_DIR}/${BUILD_ID}/index.json`)).toBe(
        true,
      );
      await store.destroy();
    });

    test('writes at once and cancels the delayed write', async () => {
      const deps = fakeDeps();
      const store = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store.set('a', entry(50));
      await store.save();
      expect(deps.clock.pendingTimers()).toBe(0);
      expect(deps.fs.files.has(`${CACHE_DIR}/${BUILD_ID}/index.json`)).toBe(
        true,
      );
      await store.destroy();
    });

    test('combines several changes into one write', async () => {
      const deps = fakeDeps();
      const store = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store.set('a', entry(50));
      await store.set('b', entry(50));
      await store.set('c', entry(50));
      // Flush microtasks so all three pending writes have scheduled their timers.
      await new Promise((r) => setImmediate(r));
      // Only one pending timer, not three
      expect(deps.clock.pendingTimers()).toBe(1);
      await store.destroy();
    });
  });

  describe('reload entries', () => {
    test('restores keys and entries from the index', async () => {
      const deps = fakeDeps();
      // First lifecycle
      const store1 = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store1.set('a', entry(50));
      await store1.set('b', entry(50));
      await store1.save();
      await store1.destroy();

      // Second lifecycle, same fs
      const store2 = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      // Force ready
      await store2.get('__force_ready__');
      expect(store2.keys.has('a')).toBe(true);
      expect(store2.keys.has('b')).toBe(true);

      const a = await store2.get('a');
      expect(a?.body.byteLength).toBe(50);
      await store2.destroy();
    });

    test('starts empty without an index', async () => {
      const deps = fakeDeps();
      const store = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      expect(await store.get('a')).toBeUndefined();
      expect(store.keys.size).toBe(0);
      await store.destroy();
    });

    test('starts empty with a corrupted index', async () => {
      const deps = fakeDeps();
      deps.fs.files.set(
        `${CACHE_DIR}/${BUILD_ID}/index.json`,
        'not valid json',
      );

      const store = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      expect(await store.get('a')).toBeUndefined();
      expect(store.keys.size).toBe(0);
      await store.destroy();
    });

    test('returns nothing for a corrupted entry file', async () => {
      const deps = fakeDeps();
      const store1 = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store1.set('a', entry(50));
      await store1.save();
      await store1.destroy();

      // Corrupt the entry file
      deps.fs.files.set(`${CACHE_DIR}/${BUILD_ID}/entries/h_a.json`, 'garbage');

      const store2 = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      expect(await store2.get('a')).toBeUndefined();
      await store2.destroy();
    });

    test('returns nothing for a missing entry file', async () => {
      const deps = fakeDeps();
      const store1 = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store1.set('a', entry(50));
      await store1.save();
      await store1.destroy();

      // Delete entry file but keep index pointing to it
      deps.fs.files.delete(`${CACHE_DIR}/${BUILD_ID}/entries/h_a.json`);

      const store2 = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      expect(await store2.get('a')).toBeUndefined();
      await store2.destroy();
    });
  });

  describe('warm up', () => {
    test('loads entries into memory', async () => {
      const deps = fakeDeps();
      const store1 = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      for (let i = 0; i < 10; i++) await store1.set(`k${i}`, entry(10));
      await store1.save();
      await store1.destroy();

      const store2 = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: true,
        },
        deps,
      );
      // Trigger ready resolution
      await store2.get('__warmup__');
      // Yield to let warmCacheFromDisk finish
      await new Promise((r) => setImmediate(r));
      await new Promise((r) => setImmediate(r));

      // Now reads should hit memory — verify by tracking subsequent reads
      const reads: string[] = [];
      const origRead = deps.fs.read.bind(deps.fs);
      deps.fs.read = async (p: string) => {
        reads.push(p);
        return origRead(p);
      };
      await store2.get('k0');
      expect(reads.length).toBe(0);
      await store2.destroy();
    });

    test('keeps tracking entries beyond the memory budget', async () => {
      const deps = fakeDeps();
      const store1 = createCacheStore(
        {
          maxByteSize: 10_000,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      for (let i = 0; i < 20; i++) await store1.set(`k${i}`, entry(100));
      await store1.save();
      await store1.destroy();

      // Smaller budget on reload — warm should bail early
      const store2 = createCacheStore(
        {
          maxByteSize: 300,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: true,
        },
        deps,
      );
      await store2.get('__force_ready__');
      await new Promise((r) => setImmediate(r));
      await new Promise((r) => setImmediate(r));
      // All 20 keys still tracked (persisted), but memory budget caps loaded count
      expect(store2.keys.size).toBe(20);
      await store2.destroy();
    });

    test('answers concurrent requests while entries load', async () => {
      const deps = fakeDeps();
      const store1 = createCacheStore(
        {
          maxByteSize: 4096,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      // More than one batch (BATCH_SIZE = 8)
      for (let i = 0; i < 16; i++) await store1.set(`k${i}`, entry(10));
      await store1.save();
      await store1.destroy();

      const store2 = createCacheStore(
        {
          maxByteSize: 4096,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: true,
        },
        deps,
      );

      // While warm is running, fire concurrent gets
      const gets: Promise<unknown>[] = [];
      for (let i = 0; i < 16; i++) gets.push(store2.get(`k${i}`));

      const results = await Promise.all(gets);
      for (const r of results) expect(r).toBeDefined();

      // Let warm complete
      await new Promise((r) => setImmediate(r));
      await new Promise((r) => setImmediate(r));
      await store2.destroy();
    });
  });

  describe('remove old builds', () => {
    test('deletes old builds when a new build starts', async () => {
      const deps = fakeDeps();

      const store1 = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: 'old-build',
          warmOnInit: false,
        },
        deps,
      );
      await store1.set('a', entry(50));
      await store1.save();
      await store1.destroy();

      expect(deps.fs.files.has(`${CACHE_DIR}/old-build/index.json`)).toBe(true);

      const store2 = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: 'new-build',
          warmOnInit: false,
        },
        deps,
      );
      await store2.get('__force_ready__');
      expect(deps.fs.files.has(`${CACHE_DIR}/old-build/index.json`)).toBe(
        false,
      );
      await store2.destroy();
    });

    test('keeps the entries of the current build', async () => {
      const deps = fakeDeps();
      const store1 = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store1.set('a', entry(50));
      await store1.save();
      await store1.destroy();

      const store2 = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      const a = await store2.get('a');
      expect(a?.body.byteLength).toBe(50);
      await store2.destroy();
    });

    test('accepts a corrupted build list', async () => {
      const deps = fakeDeps();
      deps.fs.files.set(`${CACHE_DIR}/manifest.json`, 'broken');

      const store = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store.set('a', entry(50));
      expect(await store.get('a')).toBeDefined();
      await store.destroy();
    });

    test('accepts an empty build list', async () => {
      const deps = fakeDeps();
      deps.fs.files.set(
        `${CACHE_DIR}/manifest.json`,
        JSON.stringify({ buildIds: [] }),
      );
      const store = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store.set('a', entry(50));
      expect(await store.get('a')).toBeDefined();
      await store.destroy();
    });
  });

  describe('handle disk failure', () => {
    test('keeps the entry in memory when writing fails', async () => {
      const deps = fakeDeps();
      deps.fs.failOnce('write', 'h_a.json');

      const store = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      // Should not throw
      await store.set('a', entry(50));
      // Memory copy still there
      expect(await store.get('a')).toBeDefined();
      await store.destroy();
    });

    test('ignores a failed removal', async () => {
      const deps = fakeDeps();
      const store = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store.set('a', entry(50));
      deps.fs.failOnce('remove', 'h_a.json');
      await store.delete('a'); // should not throw
      await store.destroy();
    });

    test('ignores a failed index write on close', async () => {
      const deps = fakeDeps();
      const store = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store.set('a', entry(50));
      // Wait for the entry write to settle so the failOnce only catches the index write.
      await new Promise((r) => setImmediate(r));
      deps.fs.failOnce('write', 'index.json');
      await store.destroy(); // should not throw
    });

    test('ignores a failed delayed index write', async () => {
      const deps = fakeDeps();
      const store = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store.set('a', entry(50));
      // Flush so the timer is scheduled.
      await new Promise((r) => setImmediate(r));
      // Make the upcoming index write fail.
      deps.fs.failOnce('write', 'index.json');
      // Trigger the debounced timer — the catch in scheduleIndexWrite should swallow.
      deps.clock.advance(1000);
      // Yield so the rejection surfaces and gets caught.
      await new Promise((r) => setImmediate(r));
      // Index file was never written
      expect(deps.fs.files.has(`${CACHE_DIR}/${BUILD_ID}/index.json`)).toBe(
        false,
      );
      await store.destroy();
    });
  });

  describe('load entry', () => {
    test('reads the disk once for concurrent requests', async () => {
      const deps = fakeDeps();
      const store1 = createCacheStore(
        {
          maxByteSize: 200,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store1.set('a', entry(50));
      await store1.save();
      await store1.destroy();

      const store2 = createCacheStore(
        {
          maxByteSize: 200,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );

      const reads: string[] = [];
      const origRead = deps.fs.read.bind(deps.fs);
      deps.fs.read = async (p: string) => {
        reads.push(p);
        return origRead(p);
      };

      // Force ready first so read counts after start cleanly
      await store2.get('__warmup__');
      reads.length = 0;

      const results = await Promise.all([
        store2.get('a'),
        store2.get('a'),
        store2.get('a'),
      ]);
      for (const r of results) expect(r).toBeDefined();

      const entryReads = reads.filter((r) => r.includes('h_a.json'));
      expect(entryReads.length).toBe(1);

      await store2.destroy();
    });

    test('joins a load that is already running', async () => {
      const deps = fakeDeps();
      const store1 = createCacheStore(
        {
          maxByteSize: 200,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store1.set('a', entry(50));
      await store1.save();
      await store1.destroy();

      const store2 = createCacheStore(
        {
          maxByteSize: 200,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store2.get('__warmup__');

      const p1 = store2.get('a');
      const p2 = store2.get('a');
      const [r1, r2] = await Promise.all([p1, p2]);
      expect(r1).toBeDefined();
      expect(r2).toBeDefined();
      await store2.destroy();
    });

    test('returns an entry when a write arrives during the load', async () => {
      const deps = fakeDeps();
      const store1 = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store1.set('contested', entry(100));
      await store1.save();
      await store1.destroy();

      const store2 = createCacheStore(
        {
          maxByteSize: 1024,
          cacheDir: CACHE_DIR,
          buildId: BUILD_ID,
          warmOnInit: false,
        },
        deps,
      );
      await store2.get('__warmup__');

      // Trigger disk load
      const getP = store2.get('contested');
      // Race: set arrives, populating memory before disk load resolves
      await store2.set('contested', entry(50));

      const result = await getP;
      expect(result).toBeDefined();
      await store2.destroy();
    });
  });

  describe('use real disk', () => {
    test('restores an entry after a restart', async () => {
      const dir = tmpDir();
      const store = createCacheStore({
        maxByteSize: 1024,
        cacheDir: dir,
        buildId: BUILD_ID,
        warmOnInit: false,
      });

      await store.set('a', {
        body: new Uint8Array([1, 2, 3]),
        headers: [['x-test', 'val']],
        status: 200,
        cachedAt: Date.now(),
        sMaxAge: 60,
        swr: 0,
      });
      await store.save();

      // Files exist on disk
      const indexPath = join(dir, BUILD_ID, 'index.json');
      expect(existsSync(indexPath)).toBe(true);
      const index = JSON.parse(await Bun.file(indexPath).text());
      const hash = Object.keys(index)[0];
      expect(existsSync(join(dir, BUILD_ID, 'entries', `${hash}.json`))).toBe(
        true,
      );

      await store.destroy();

      // Reload from disk
      const store2 = createCacheStore({
        maxByteSize: 1024,
        cacheDir: dir,
        buildId: BUILD_ID,
        warmOnInit: true,
      });
      const a = await store2.get('a');
      expect(a).toBeDefined();
      expect(Array.from(a?.body ?? [])).toEqual([1, 2, 3]);
      await store2.destroy();
    });

    test('returns nothing for a missing file', async () => {
      const deps = defaultDeps();
      expect(
        await deps.fs.read(`/tmp/nonexistent-${Math.random()}`),
      ).toBeUndefined();
    });

    test('writes, reads and removes a file', async () => {
      const deps = defaultDeps();
      const dir = tmpDir();
      mkdirSync(dir, { recursive: true });
      const path = join(dir, 'test.txt');
      expect(await deps.fs.exists(path)).toBe(false);
      await deps.fs.write(path, 'hello');
      expect(await deps.fs.exists(path)).toBe(true);
      expect(await deps.fs.read(path)).toBe('hello');
      await deps.fs.remove(path);
      expect(await deps.fs.exists(path)).toBe(false);
    });

    test('creates nested directories', async () => {
      const deps = defaultDeps();
      const dir = tmpDir();
      const nested = join(dir, 'a', 'b', 'c');
      await deps.fs.mkdir(nested);
      // Verify by writing a file inside it
      const path = join(nested, 'file.txt');
      await deps.fs.write(path, 'ok');
      expect(await deps.fs.read(path)).toBe('ok');
    });

    test('removes a directory with its files', async () => {
      const deps = defaultDeps();
      const dir = tmpDir();
      const sub = join(dir, 'sub');
      await deps.fs.mkdir(sub);
      await deps.fs.write(join(sub, 'a.txt'), 'a');
      await deps.fs.write(join(sub, 'b.txt'), 'b');
      expect(await deps.fs.exists(join(sub, 'a.txt'))).toBe(true);
      await deps.fs.removeDir(sub);
      expect(await deps.fs.exists(join(sub, 'a.txt'))).toBe(false);
      expect(await deps.fs.exists(sub)).toBe(false);
    });
  });

  describe('read clock', () => {
    test('returns the current time', () => {
      const deps = defaultDeps();
      const before = Date.now();
      const now = deps.clock.now();
      const after = Date.now();
      expect(now).toBeGreaterThanOrEqual(before);
      expect(now).toBeLessThanOrEqual(after);
    });
  });

  describe('hash key', () => {
    test('returns the same SHA 256 digest for the same key', () => {
      const deps = defaultDeps();
      const a = deps.hash('hello');
      const b = deps.hash('hello');
      const c = deps.hash('world');
      expect(a).toBe(b);
      expect(a).not.toBe(c);
      expect(a).toMatch(/^[0-9a-f]{64}$/);
    });
  });

  describe('schedule timer', () => {
    test('fires when due unless it is cleared', async () => {
      const deps = defaultDeps();
      let fired = false;
      const handle = deps.clock.setTimeout(() => {
        fired = true;
      }, 5);
      await new Promise((r) => setTimeout(r, 20));
      expect(fired).toBe(true);

      let firedClearable = false;
      const handle2 = deps.clock.setTimeout(() => {
        firedClearable = true;
      }, 5);
      handle2.clear();
      await new Promise((r) => setTimeout(r, 20));
      expect(firedClearable).toBe(false);
      // Just to keep handle in scope and exercise the type
      expect(handle).toBeDefined();
    });
  });
});
