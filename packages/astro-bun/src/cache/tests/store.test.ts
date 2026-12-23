import { describe, expect, spyOn, test } from 'bun:test';
import { existsSync, mkdirSync, readdirSync, rmSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { CacheEntry } from '../../types.ts';
import {
  __test__,
  createCacheStore,
  defaultDeps,
  type StoreDeps,
  type StoreOptions,
} from '../store.ts';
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

type FakeDeps = ReturnType<typeof fakeDeps>;

const ENTRIES_DIR = `${CACHE_DIR}/${BUILD_ID}/entries`;
const INDEX_PATH = `${CACHE_DIR}/${BUILD_ID}/index.json`;
const MANIFEST_PATH = `${CACHE_DIR}/manifest.json`;

/** File size of `entry(50)`. */
const FILE_SIZE = Buffer.byteLength(__test__.encodeEntry(entry(50)));
/** Room for two files of that size, the index and the build list. */
const TWO_FILES = 2 * FILE_SIZE + 100;

function openStore(deps: StoreDeps, options: Partial<StoreOptions> = {}) {
  return createCacheStore(
    {
      maxByteSize: 1024,
      maxDiskByteSize: 1024 * 1024,
      cacheDir: CACHE_DIR,
      buildId: BUILD_ID,
      warmOnInit: false,
      ...options,
    },
    deps,
  );
}

function hasEntryFile(deps: FakeDeps, key: string): boolean {
  return deps.fs.files.has(`${ENTRIES_DIR}/h_${key}.json`);
}

function diskBytes(deps: FakeDeps): number {
  let bytes = 0;
  for (const data of deps.fs.files.values()) bytes += Buffer.byteLength(data);
  return bytes;
}

/** Record the size of all files after every write. */
function recordDiskBytes(deps: FakeDeps): number[] {
  const sizes: number[] = [];
  const write = deps.fs.write;
  deps.fs.write = async (path, data) => {
    await write(path, data);
    sizes.push(diskBytes(deps));
  };
  return sizes;
}

/** Hold back an operation on one file until `release` is called. */
function pauseFile(deps: FakeDeps, op: 'read' | 'write', match: string) {
  const started = Promise.withResolvers<void>();
  const released = Promise.withResolvers<void>();
  const pause = async (path: string) => {
    if (!path.includes(match)) return;
    started.resolve();
    await released.promise;
  };
  const { read, write } = deps.fs;
  if (op === 'read') {
    deps.fs.read = async (path) => {
      const data = await read(path);
      await pause(path);
      return data;
    };
  } else {
    deps.fs.write = async (path, data) => {
      await pause(path);
      await write(path, data);
    };
  }
  return { started: started.promise, release: () => released.resolve() };
}

/** Let all started disk changes finish without saving the index. */
function settle(): Promise<void> {
  return new Promise((resolve) => setImmediate(resolve));
}

describe('Cache', () => {
  describe('entry', () => {
    describe('order', () => {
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

    describe('encode', () => {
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

    describe('store', () => {
      test('returns a stored entry', async () => {
        const store = createCacheStore(
          {
            maxByteSize: 1024,
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
            cacheDir: CACHE_DIR,
            buildId: BUILD_ID,
            warmOnInit: false,
          },
          fakeDeps(),
        );
        await store.set('a', entry(50));
        await store.set('b', entry(50));
        expect((await store.keys()).has('a')).toBe(true);
        expect((await store.keys()).has('b')).toBe(true);
        expect((await store.keys()).size).toBe(2);
        await store.destroy();
      });

      test('rejects an entry larger than the memory budget', async () => {
        const store = createCacheStore(
          {
            maxByteSize: 100,
            maxDiskByteSize: 1024 * 1024,
            cacheDir: CACHE_DIR,
            buildId: BUILD_ID,
            warmOnInit: false,
          },
          fakeDeps(),
        );
        await store.set('huge', entry(200));
        expect(await store.get('huge')).toBeUndefined();
        expect((await store.keys()).has('huge')).toBe(false);
        await store.destroy();
      });

      test('counts only the new size of a replaced entry', async () => {
        const store = createCacheStore(
          {
            maxByteSize: 200,
            maxDiskByteSize: 1024 * 1024,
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

    describe('read', () => {
      test('returns nothing for a missing key', async () => {
        const store = createCacheStore(
          {
            maxByteSize: 1024,
            maxDiskByteSize: 1024 * 1024,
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

    describe('delete', () => {
      test('removes the entry from memory and disk', async () => {
        const deps = fakeDeps();
        const store = createCacheStore(
          {
            maxByteSize: 1024,
            maxDiskByteSize: 1024 * 1024,
            cacheDir: CACHE_DIR,
            buildId: BUILD_ID,
            warmOnInit: false,
          },
          deps,
        );
        await store.set('a', entry(100));
        await store.save();
        expect(
          deps.fs.files.has(`${CACHE_DIR}/${BUILD_ID}/entries/h_a.json`),
        ).toBe(true);
        await store.delete('a');
        await store.save();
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
            maxDiskByteSize: 1024 * 1024,
            cacheDir: CACHE_DIR,
            buildId: BUILD_ID,
            warmOnInit: false,
          },
          fakeDeps(),
        );
        await store.delete('never-set');
        await store.destroy();
      });

      test('never brings back an entry deleted during a write', async () => {
        const deps = fakeDeps();
        const { started, release } = pauseFile(deps, 'write', 'h_a.json');
        const store = openStore(deps);

        await store.set('a', entry(50));
        await started;
        await store.delete('a');
        release();
        await store.save();

        expect(hasEntryFile(deps, 'a')).toBe(false);
        expect(await store.get('a')).toBeUndefined();
        expect((await store.keys()).size).toBe(0);
        await store.destroy();
      });

      test('never brings back an entry deleted during a read', async () => {
        const deps = fakeDeps();
        const store1 = openStore(deps);
        await store1.set('a', entry(50));
        await store1.destroy();

        const { started, release } = pauseFile(deps, 'read', 'h_a.json');
        const store2 = openStore(deps);
        const reading = store2.get('a');
        await started;
        await store2.delete('a');
        release();

        expect(await reading).toBeUndefined();
        expect(await store2.get('a')).toBeUndefined();
        expect((await store2.keys()).size).toBe(0);
        await store2.destroy();
      });
    });

    describe('evict', () => {
      test('keeps an evicted entry on disk', async () => {
        const deps = fakeDeps();
        const store = createCacheStore(
          {
            maxByteSize: 200,
            maxDiskByteSize: 1024 * 1024,
            cacheDir: CACHE_DIR,
            buildId: BUILD_ID,
            warmOnInit: false,
          },
          deps,
        );
        await store.set('a', entry(100));
        await store.set('b', entry(100));
        await store.set('c', entry(100)); // evicts 'a' from memory
        await store.save();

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
            maxDiskByteSize: 1024 * 1024,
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

    describe('reload', () => {
      test('restores keys and entries from the index', async () => {
        const deps = fakeDeps();
        // First lifecycle
        const store1 = createCacheStore(
          {
            maxByteSize: 1024,
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
            cacheDir: CACHE_DIR,
            buildId: BUILD_ID,
            warmOnInit: false,
          },
          deps,
        );
        // Force ready
        await store2.get('__force_ready__');
        expect((await store2.keys()).has('a')).toBe(true);
        expect((await store2.keys()).has('b')).toBe(true);

        const a = await store2.get('a');
        expect(a?.body.byteLength).toBe(50);
        await store2.destroy();
      });

      test('starts empty without an index', async () => {
        const deps = fakeDeps();
        const store = createCacheStore(
          {
            maxByteSize: 1024,
            maxDiskByteSize: 1024 * 1024,
            cacheDir: CACHE_DIR,
            buildId: BUILD_ID,
            warmOnInit: false,
          },
          deps,
        );
        expect(await store.get('a')).toBeUndefined();
        expect((await store.keys()).size).toBe(0);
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
            maxDiskByteSize: 1024 * 1024,
            cacheDir: CACHE_DIR,
            buildId: BUILD_ID,
            warmOnInit: false,
          },
          deps,
        );
        expect(await store.get('a')).toBeUndefined();
        expect((await store.keys()).size).toBe(0);
        await store.destroy();
      });

      test('returns nothing for a corrupted entry file', async () => {
        const deps = fakeDeps();
        const store1 = createCacheStore(
          {
            maxByteSize: 1024,
            maxDiskByteSize: 1024 * 1024,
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
        deps.fs.files.set(
          `${CACHE_DIR}/${BUILD_ID}/entries/h_a.json`,
          'garbage',
        );

        const store2 = createCacheStore(
          {
            maxByteSize: 1024,
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
            cacheDir: CACHE_DIR,
            buildId: BUILD_ID,
            warmOnInit: false,
          },
          deps,
        );
        expect(await store2.get('a')).toBeUndefined();
        await store2.destroy();
      });

      test('ignores an index with unexpected content', async () => {
        for (const index of ['null', '["a"]', '{"h_a":1}']) {
          const deps = fakeDeps();
          deps.fs.files.set(INDEX_PATH, index);
          deps.fs.files.set(
            `${ENTRIES_DIR}/h_a.json`,
            __test__.encodeEntry(entry(50)),
          );

          const store = openStore(deps);

          expect((await store.keys()).size, index).toBe(0);
          await store.set('a', entry(10));
          expect((await store.get('a'))?.body.byteLength, index).toBe(10);
          await store.destroy();
        }
      });

      test('deletes a corrupted entry file', async () => {
        const deps = fakeDeps();
        const store1 = openStore(deps);
        await store1.set('a', entry(50));
        await store1.destroy();
        deps.fs.files.set(`${ENTRIES_DIR}/h_a.json`, 'garbage');

        const store2 = openStore(deps);
        expect(await store2.get('a')).toBeUndefined();
        await store2.save();

        expect(hasEntryFile(deps, 'a')).toBe(false);
        expect(deps.fs.files.get(INDEX_PATH)).toBe('{}');
        await store2.destroy();
      });
    });

    describe('load', () => {
      test('reads the disk once for concurrent requests', async () => {
        const deps = fakeDeps();
        const store1 = createCacheStore(
          {
            maxByteSize: 200,
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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
  });

  describe('disk size', () => {
    describe('limit', () => {
      test('deletes the least recently used entries', async () => {
        const deps = fakeDeps();
        const sizes = recordDiskBytes(deps);
        const maxDiskByteSize = 1500;
        // Memory holds one entry, so the others come from disk.
        const store = openStore(deps, { maxByteSize: 50, maxDiskByteSize });

        await store.set('popular', entry(50));
        for (let i = 0; i < 30; i++) {
          await store.set(`page${i}`, entry(50));
          await store.save();
          expect(await store.get('popular')).toBeDefined();
        }

        expect(Math.max(...sizes)).toBeLessThanOrEqual(maxDiskByteSize);
        expect(hasEntryFile(deps, 'popular')).toBe(true);
        expect(hasEntryFile(deps, 'page29')).toBe(true);
        expect(await store.get('page0')).toBeUndefined();
        await store.destroy();
      });

      test('rejects an entry whose file exceeds the limit', async () => {
        const deps = fakeDeps();
        const store = openStore(deps, { maxDiskByteSize: 1000 });

        await store.set(
          'a',
          entry(1, { headers: [['x-a', 'a'.repeat(1000)]] }),
        );
        await store.save();

        expect(await store.get('a')).toBeUndefined();
        expect(hasEntryFile(deps, 'a')).toBe(false);
        await store.destroy();
      });

      test('counts the index file', async () => {
        const deps = fakeDeps();
        const sizes = recordDiskBytes(deps);
        const maxDiskByteSize = 5000;
        const store = openStore(deps, { maxDiskByteSize });

        for (let i = 0; i < 20; i++) {
          await store.set(`${i}${'k'.repeat(300)}`, entry(1));
          await store.save();
        }

        const indexSize = deps.fs.files.get(INDEX_PATH)?.length ?? 0;
        expect(indexSize).toBeGreaterThan(maxDiskByteSize / 2);
        expect(Math.max(...sizes)).toBeLessThanOrEqual(maxDiskByteSize);
        await store.destroy();
      });

      test('keeps the order of use after a restart', async () => {
        const deps = fakeDeps();
        const store1 = openStore(deps);
        for (const key of ['a', 'b', 'c']) await store1.set(key, entry(50));
        await store1.save();
        await store1.get('a');
        await store1.save();

        const store2 = openStore(deps, { maxDiskByteSize: TWO_FILES });
        await store2.keys();
        await store2.save();

        expect(hasEntryFile(deps, 'a')).toBe(true);
        expect(hasEntryFile(deps, 'b')).toBe(false);
        expect(hasEntryFile(deps, 'c')).toBe(true);
        await store2.destroy();
      });

      test('deletes files missing from the index', async () => {
        const deps = fakeDeps();
        const store1 = openStore(deps);
        await store1.set('listed', entry(50));
        await store1.save();
        await store1.set('unlisted', entry(50));
        await settle();
        expect(hasEntryFile(deps, 'unlisted')).toBe(true);

        const store2 = openStore(deps);
        expect([...(await store2.keys())]).toEqual(['listed']);
        await store2.save();

        expect(hasEntryFile(deps, 'listed')).toBe(true);
        expect(hasEntryFile(deps, 'unlisted')).toBe(false);
        await store2.destroy();
      });

      test('stays within the limit after a crash', async () => {
        for (const damagedIndex of [undefined, '{"h_a']) {
          const deps = fakeDeps();
          const sizes = recordDiskBytes(deps);
          const options = { maxDiskByteSize: 1500 };
          const store1 = openStore(deps, options);
          for (let i = 0; i < 4; i++) await store1.set(`old${i}`, entry(50));
          await store1.save();
          for (let i = 4; i < 8; i++) await store1.set(`old${i}`, entry(50));
          await settle();
          if (damagedIndex) deps.fs.files.set(INDEX_PATH, damagedIndex);

          const store2 = openStore(deps, options);
          for (let i = 0; i < 20; i++) await store2.set(`new${i}`, entry(50));
          await store2.save();

          expect(Math.max(...sizes), damagedIndex).toBeLessThanOrEqual(1500);
          expect(hasEntryFile(deps, 'new19'), damagedIndex).toBe(true);
          await store2.destroy();
        }
      });

      test('counts a file until its deletion succeeds', async () => {
        const deps = fakeDeps();
        const sizes = recordDiskBytes(deps);
        const store = openStore(deps, { maxDiskByteSize: TWO_FILES });
        await store.set('a', entry(50));
        await store.set('b', entry(50));
        await store.save();

        // Once for the deletion and once for the retry before the next write.
        deps.fs.failOnce('remove', 'h_a.json');
        deps.fs.failOnce('remove', 'h_a.json');
        await store.delete('a');
        await store.set('c', entry(50));
        await store.save();
        expect(hasEntryFile(deps, 'a')).toBe(true);
        expect(hasEntryFile(deps, 'b')).toBe(false);
        expect(hasEntryFile(deps, 'c')).toBe(true);

        await store.set('d', entry(50));
        await store.save();
        expect(hasEntryFile(deps, 'a')).toBe(false);
        expect(hasEntryFile(deps, 'c')).toBe(true);
        expect(hasEntryFile(deps, 'd')).toBe(true);
        expect(Math.max(...sizes)).toBeLessThanOrEqual(TWO_FILES);
        await store.destroy();
      });

      test('stops writing when no file can be deleted', async () => {
        const deps = fakeDeps();
        deps.fs.remove = async () => {
          throw new Error('fake remove failure');
        };
        const store = openStore(deps, { maxDiskByteSize: TWO_FILES });
        const keys = ['a', 'b', 'c', 'd', 'e'];

        for (const key of keys) await store.set(key, entry(50));
        await store.save();

        expect(keys.filter((key) => hasEntryFile(deps, key))).toEqual([
          'a',
          'b',
        ]);
        expect(diskBytes(deps)).toBeLessThanOrEqual(TWO_FILES);
        for (const key of keys) {
          expect(await store.get(key), key).toBeDefined();
        }
        await store.destroy();
      });

      test('frees the space of deleted entries in the index file', async () => {
        const oldKeys = [0, 1, 2, 3].map((i) => `${i}${'k'.repeat(500)}`);
        // Too large to fit next to the old index, even without any other entry.
        const large = entry(1, { headers: [['x-a', 'a'.repeat(1000)]] });

        for (const indexWriteFails of [false, true]) {
          const deps = fakeDeps();
          const sizes = recordDiskBytes(deps);
          const store = openStore(deps, { maxDiskByteSize: 5000 });
          for (const key of oldKeys) await store.set(key, entry(1));
          await store.save();
          expect(oldKeys.every((key) => hasEntryFile(deps, key))).toBe(true);

          if (indexWriteFails) deps.fs.failOnce('write', 'index.json');
          await store.set('large', large);
          await store.save();

          expect(hasEntryFile(deps, 'large')).toBe(!indexWriteFails);
          expect(await store.get('large')).toBeDefined();
          expect(oldKeys.map((key) => hasEntryFile(deps, key))).toEqual([
            false,
            true,
            true,
            true,
          ]);
          expect(Math.max(...sizes)).toBeLessThanOrEqual(5000);
          await store.destroy();
        }
      });

      test('counts a read during a pending write as use', async () => {
        const deps = fakeDeps();
        const { started, release } = pauseFile(deps, 'write', 'h_a.json');
        const store = openStore(deps, { maxDiskByteSize: TWO_FILES });

        await store.set('a', entry(50));
        await started;
        await store.set('b', entry(50));
        await store.get('a');
        await store.set('c', entry(50));
        release();
        await store.save();

        expect(hasEntryFile(deps, 'a')).toBe(true);
        expect(hasEntryFile(deps, 'b')).toBe(false);
        expect(hasEntryFile(deps, 'c')).toBe(true);
        await store.destroy();
      });

      test('keeps files used more recently than a pending entry', async () => {
        const deps = fakeDeps();
        const { started, release } = pauseFile(deps, 'write', 'h_a.json');
        const store = openStore(deps, { maxDiskByteSize: TWO_FILES });

        await store.set('a', entry(50));
        await started;
        await store.set('b', entry(50));
        await store.set('c', entry(50));
        await store.get('a');
        await store.get('b');
        release();
        await store.save();

        expect(hasEntryFile(deps, 'a')).toBe(true);
        expect(hasEntryFile(deps, 'b')).toBe(true);
        expect(hasEntryFile(deps, 'c')).toBe(false);
        expect(await store.get('c')).toBeDefined();
        await store.destroy();
      });

      test('keeps no files with a limit of zero', async () => {
        const deps = fakeDeps();
        for (const buildId of ['old-build', BUILD_ID]) {
          const store = openStore(deps, { buildId });
          await store.set('a', entry(50));
          await store.destroy();
        }
        expect(deps.fs.files.size).toBeGreaterThan(0);

        const store = openStore(deps, { maxDiskByteSize: 0 });
        expect(await store.get('a')).toBeUndefined();
        await store.set('a', entry(50));
        await store.destroy();

        expect(await store.get('a')).toBeUndefined();
        expect([...deps.fs.files.keys()]).toEqual([]);
      });

      test('retries a failed removal with a limit of zero', async () => {
        const options = { buildId: 'new-build', maxDiskByteSize: 0 };
        for (const [op, match] of [
          ['removeDir', BUILD_ID],
          ['removeDir', 'new-build'],
          ['remove', 'manifest.json'],
        ] as const) {
          const deps = fakeDeps();
          const oldStore = openStore(deps);
          await oldStore.set('a', entry(50));
          await oldStore.destroy();

          deps.fs.failOnce(op, match);
          const store1 = openStore(deps, options);
          expect(await store1.get('a')).toBeUndefined();
          expect(deps.fs.files.has(MANIFEST_PATH), match).toBe(true);

          const store2 = openStore(deps, options);
          expect(await store2.get('a')).toBeUndefined();
          expect(deps.fs.files.size, match).toBe(0);
        }
      });
    });
  });

  describe('index', () => {
    describe('save', () => {
      test('lists every stored entry', async () => {
        const deps = fakeDeps();
        const store = createCacheStore(
          {
            maxByteSize: 1024,
            maxDiskByteSize: 1024 * 1024,
            cacheDir: CACHE_DIR,
            buildId: BUILD_ID,
            warmOnInit: false,
          },
          deps,
        );
        await store.set('a', entry(50));
        await store.set('b', entry(50));
        await store.save();

        const indexRaw = deps.fs.files.get(
          `${CACHE_DIR}/${BUILD_ID}/index.json`,
        );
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
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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
  });

  describe('memory', () => {
    describe('warm up', () => {
      test('loads entries into memory', async () => {
        const deps = fakeDeps();
        const store1 = createCacheStore(
          {
            maxByteSize: 1024,
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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
        expect((await store2.keys()).size).toBe(20);
        await store2.destroy();
      });

      test('answers concurrent requests while entries load', async () => {
        const deps = fakeDeps();
        const store1 = createCacheStore(
          {
            maxByteSize: 4096,
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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

      test('loads the most recently used entries first', async () => {
        const deps = fakeDeps();
        const store1 = openStore(deps, { maxByteSize: 10_000 });
        for (let i = 0; i < 10; i++) await store1.set(`k${i}`, entry(100));
        await store1.save();
        await store1.get('k0');
        await store1.destroy();

        const store2 = openStore(deps, { maxByteSize: 200, warmOnInit: true });
        await store2.keys();
        await settle();

        const reads: string[] = [];
        const { read } = deps.fs;
        deps.fs.read = async (path) => {
          reads.push(path);
          return read(path);
        };
        expect(await store2.get('k0')).toBeDefined();
        expect(await store2.get('k9')).toBeDefined();
        expect(reads).toEqual([]);
        await store2.destroy();
      });
    });
  });

  describe('old build', () => {
    describe('remove', () => {
      test('deletes old builds when a new build starts', async () => {
        const deps = fakeDeps();

        const store1 = createCacheStore(
          {
            maxByteSize: 1024,
            maxDiskByteSize: 1024 * 1024,
            cacheDir: CACHE_DIR,
            buildId: 'old-build',
            warmOnInit: false,
          },
          deps,
        );
        await store1.set('a', entry(50));
        await store1.save();
        await store1.destroy();

        expect(deps.fs.files.has(`${CACHE_DIR}/old-build/index.json`)).toBe(
          true,
        );

        const store2 = createCacheStore(
          {
            maxByteSize: 1024,
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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

      test('retries a failed removal on the next start', async () => {
        const deps = fakeDeps();
        const oldStore = openStore(deps, { buildId: 'old-build' });
        await oldStore.set('a', entry(50));
        await oldStore.destroy();
        const oldIndexPath = `${CACHE_DIR}/old-build/index.json`;

        deps.fs.failOnce('removeDir', 'old-build');
        const store1 = openStore(deps);
        await store1.set('a', entry(50));
        expect(await store1.get('a')).toBeDefined();
        await store1.destroy();
        expect(deps.fs.files.has(oldIndexPath)).toBe(true);

        const store2 = openStore(deps);
        expect(await store2.get('a')).toBeDefined();
        expect(deps.fs.files.has(oldIndexPath)).toBe(false);
        expect(deps.fs.files.get(MANIFEST_PATH)).toBe(
          JSON.stringify({ buildIds: [BUILD_ID] }),
        );
        await store2.destroy();
      });

      test('accepts a build list with unexpected content', async () => {
        const manifests = [
          'null',
          '{}',
          '{"buildIds":"old-build"}',
          '{"buildIds":[1,null,""]}',
        ];
        for (const manifest of manifests) {
          const deps = fakeDeps();
          const otherPath = `${CACHE_DIR}/other.txt`;
          deps.fs.files.set(MANIFEST_PATH, manifest);
          deps.fs.files.set(otherPath, 'not from the cache');

          const store = openStore(deps);
          await store.set('a', entry(50));

          expect(await store.get('a'), manifest).toBeDefined();
          // An empty ID must not stand for the whole cache directory.
          expect(deps.fs.files.has(otherPath), manifest).toBe(true);
          expect(deps.fs.files.get(MANIFEST_PATH), manifest).toBe(
            JSON.stringify({ buildIds: [BUILD_ID] }),
          );
          await store.destroy();
        }
      });
    });
  });

  describe('disk failure', () => {
    describe('handle', () => {
      test('works from memory when the directory cannot be set up', async () => {
        const log = spyOn(console, 'error').mockImplementation(() => {});
        for (const [op, match] of [
          ['mkdir', CACHE_DIR],
          ['write', 'manifest.json'],
        ] as const) {
          const deps = fakeDeps();
          deps.fs.failOnce(op, match);
          const store = openStore(deps);

          expect(await store.get('a'), op).toBeUndefined();
          await store.set('a', entry(50));
          await store.save();

          expect(await store.get('a'), op).toBeDefined();
          expect([...(await store.keys())], op).toEqual(['a']);
          expect(deps.fs.files.size, op).toBe(0);
          await store.delete('a');
          expect(await store.get('a'), op).toBeUndefined();
          await store.destroy();
        }
        expect(log).toHaveBeenCalledTimes(2);
        log.mockRestore();
      });

      test('keeps the entry in memory when writing fails', async () => {
        const deps = fakeDeps();
        deps.fs.failOnce('write', 'h_a.json');

        const store = createCacheStore(
          {
            maxByteSize: 1024,
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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
            maxDiskByteSize: 1024 * 1024,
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
  });

  describe('real disk', () => {
    describe('use', () => {
      test('restores an entry after a restart', async () => {
        const dir = tmpDir();
        const store = createCacheStore({
          maxByteSize: 1024,
          maxDiskByteSize: 1024 * 1024,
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
          maxDiskByteSize: 1024 * 1024,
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

      test('lists files with their size', async () => {
        const { fs } = defaultDeps();
        const dir = tmpDir();
        await fs.mkdir(dir);
        await fs.write(join(dir, 'a.txt'), 'é');
        await fs.write(join(dir, 'b.txt'), '');

        const files = await fs.list(dir);

        expect(files.sort((a, b) => a.name.localeCompare(b.name))).toEqual([
          { name: 'a.txt', size: 2 },
          { name: 'b.txt', size: 0 },
        ]);
        await fs.removeDir(dir);
      });

      test('writes nothing into a missing directory', async () => {
        const { fs } = defaultDeps();
        const dir = tmpDir();

        await expect(fs.write(join(dir, 'a.txt'), 'a')).rejects.toThrow(
          'ENOENT',
        );

        expect(existsSync(dir)).toBe(false);
      });

      test('keeps the files within the limit', async () => {
        const dir = tmpDir();
        const options = { cacheDir: dir, maxDiskByteSize: 3000 };
        const measure = () =>
          readdirSync(dir, { recursive: true, encoding: 'utf8' })
            .map((name) => statSync(join(dir, name)))
            .filter((stats) => stats.isFile())
            .reduce((sum, stats) => sum + stats.size, 0);

        for (const run of ['first', 'second']) {
          const store = openStore(defaultDeps(), options);
          for (let i = 0; i < 30; i++) {
            await store.set(`${run}${i}`, entry(50));
            await store.save();
            expect(measure(), `${run} ${i}`).toBeLessThanOrEqual(3000);
          }
          // The limit leaves room for several entries.
          expect(measure(), run).toBeGreaterThan(1500);
          await store.destroy();
        }
        rmSync(dir, { recursive: true });
      });
    });
  });

  describe('clock', () => {
    describe('read', () => {
      test('returns the current time', () => {
        const deps = defaultDeps();
        const before = Date.now();
        const now = deps.clock.now();
        const after = Date.now();
        expect(now).toBeGreaterThanOrEqual(before);
        expect(now).toBeLessThanOrEqual(after);
      });
    });
  });

  describe('key', () => {
    describe('hash', () => {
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
  });

  describe('timer', () => {
    describe('schedule', () => {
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
});
