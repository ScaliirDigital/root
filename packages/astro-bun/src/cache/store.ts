import { mkdir, readdir, rm } from 'node:fs/promises';
import { join } from 'node:path';
import type { CacheEntry } from '../types.ts';

/**
 * Two-tier byte-limited LRU cache (functional).
 *
 * L1: in-memory LRU via doubly-linked list nodes.
 * L2: per-entry JSON files on disk, with a limit of their own.
 *
 * Entries evicted from memory stay on disk and reload on next get(). Disk
 * changes run one after another and make room before they write, so the files
 * never exceed the disk limit.
 * TTL is not enforced here — `serve.ts` checks cachedAt + sMaxAge.
 */

// ─── Types ────────────────────────────────────────────────────────────────

type ListSentinel = {
  kind: 'sentinel';
  older: ListNode;
  newer: ListNode;
};

type ListEntry = {
  kind: 'entry';
  key: string;
  value: CacheEntry;
  size: number;
  older: ListNode;
  newer: ListNode;
};

type ListNode = ListSentinel | ListEntry;

/** A complete entry file on disk. */
type DiskFile = {
  hash: string;
  size: number;
  /** Bytes that the entry takes up in the index file. */
  indexSize: number;
};

/** An entry on its way to disk. */
type PendingWrite = {
  value: CacheEntry;
  data: string;
  file: DiskFile;
};

type StoreState = {
  entries: Map<string, ListEntry>;
  head: ListSentinel;
  tail: ListSentinel;
  currentBytes: number;
  maxByteSize: number;
  maxDiskByteSize: number;
  cacheDir: string;
  buildId: string;
  warmOnInit: boolean;
  entriesDir: string;
  indexPath: string;
  /** Entry files by key. */
  files: Map<string, DiskFile>;
  /** Keys with a file or a pending write, least recently used first. */
  usage: Set<string>;
  /** Sizes of files to delete, by path. They count until they are gone. */
  leftovers: Map<string, number>;
  /** Total size of `files` and `leftovers`. */
  fileBytes: number;
  /** Size of the index file once it lists all of `files`. */
  indexBytes: number;
  /** Size of the index file as it is on disk. */
  storedIndexBytes: number;
  manifestBytes: number;
  indexDirty: boolean;
  indexTimer: ReturnType<typeof setTimeout> | undefined;
  pendingWrites: Map<string, PendingWrite>;
  /** Settles when all disk changes so far are done. Never rejects. */
  diskQueue: Promise<void>;
  pendingLoads: Map<string, Promise<CacheEntry | undefined>>;
  /** Whether the cache directory could not be set up. Memory still works. */
  isMemoryOnly: boolean;
  ready: Promise<void> | true;
  deps: StoreDeps;
};

export type StoreOptions = {
  maxByteSize: number;
  /** Limit for the total size of all cache files. */
  maxDiskByteSize: number;
  cacheDir: string;
  buildId: string;
  warmOnInit: boolean;
};

export type StoreDeps = {
  fs: FileSystem;
  clock: Clock;
  hash: (input: string) => string;
};

export type FileSystem = {
  read: (path: string) => Promise<string | undefined>;
  write: (path: string, data: string) => Promise<void>;
  remove: (path: string) => Promise<void>;
  exists: (path: string) => Promise<boolean>;
  /** List the files in a directory with their sizes in bytes. */
  list: (path: string) => Promise<{ name: string; size: number }[]>;
  mkdir: (path: string) => Promise<void>;
  removeDir: (path: string) => Promise<void>;
};

export type Clock = {
  now: () => number;
  setTimeout: (fn: () => void, ms: number) => TimerHandle;
};

export type TimerHandle = {
  clear: () => void;
};

export type CacheStore = {
  get: (key: string) => Promise<CacheEntry | undefined>;
  set: (key: string, value: CacheEntry) => Promise<void>;
  delete: (key: string) => Promise<void>;
  keys: () => Promise<ReadonlySet<string>>;
  save: () => Promise<void>;
  destroy: () => Promise<void>;
};

// ─── Pure: LRU list operations ────────────────────────────────────────────

function createListSentinel(): ListSentinel {
  const node = { kind: 'sentinel' } as ListSentinel;
  node.older = node;
  node.newer = node;
  return node;
}

function createListEntry(
  key: string,
  value: CacheEntry,
  size: number,
): ListEntry {
  return { kind: 'entry', key, value, size } as ListEntry;
}

/** Insert `node` right after `neighbor`. After the head is the front. */
function listInsertFront(neighbor: ListNode, node: ListEntry): void {
  node.older = neighbor;
  node.newer = neighbor.newer;
  neighbor.newer.older = node;
  neighbor.newer = node;
}

function listDetach(node: ListEntry): void {
  node.older.newer = node.newer;
  node.newer.older = node.older;
}

function listMoveToFront(head: ListSentinel, node: ListEntry): void {
  listDetach(node);
  listInsertFront(head, node);
}

// ─── Pure: serialization ──────────────────────────────────────────────────

function encodeEntry(entry: CacheEntry): string {
  return JSON.stringify({ ...entry, body: Array.from(entry.body) });
}

function decodeEntry(raw: string): CacheEntry {
  const parsed = JSON.parse(raw);
  return { ...parsed, body: new Uint8Array(parsed.body) };
}

// ─── Pure: eviction ───────────────────────────────────────────────────────

function evictUntilUnderBudget(state: StoreState): void {
  while (state.currentBytes > state.maxByteSize && state.entries.size > 0) {
    const oldest = state.tail.older;
    if (oldest.kind === 'sentinel') break;
    listDetach(oldest);
    state.entries.delete(oldest.key);
    state.currentBytes -= oldest.size;
  }
}

// ─── Default IO adapters (Bun-backed) ─────────────────────────────────────

function defaultFileSystem(): FileSystem {
  return {
    async read(path) {
      const file = Bun.file(path);
      if (!(await file.exists())) return undefined;
      return file.text();
    },
    async write(path, data) {
      // Bun would create missing directories. A server that still runs after
      // its cache directory was deleted must not bring the directory back.
      await Bun.write(path, data, { createPath: false });
    },
    async remove(path) {
      await rm(path, { force: true });
    },
    async exists(path) {
      return Bun.file(path).exists();
    },
    async list(path) {
      const names = await readdir(path);
      // The size is 0 for a file that vanished meanwhile.
      return names.map((name) => ({
        name,
        size: Bun.file(join(path, name)).size,
      }));
    },
    async mkdir(path) {
      await mkdir(path, { recursive: true });
    },
    async removeDir(path) {
      await rm(path, { recursive: true, force: true });
    },
  };
}

function defaultClock(): Clock {
  return {
    now: () => Date.now(),
    setTimeout(fn, ms) {
      const t = setTimeout(fn, ms);
      t.unref();
      return { clear: () => clearTimeout(t) };
    },
  };
}

function defaultHash(input: string): string {
  const hasher = new Bun.CryptoHasher('sha256');
  hasher.update(input);
  return hasher.digest('hex');
}

export function defaultDeps(): StoreDeps {
  return {
    fs: defaultFileSystem(),
    clock: defaultClock(),
    hash: defaultHash,
  };
}

// ─── Disk accounting ──────────────────────────────────────────────────────

/** An empty index file: `{}`. */
const EMPTY_INDEX_BYTES = 2;

function entryFilePath(state: StoreState, hash: string): string {
  return join(state.entriesDir, `${hash}.json`);
}

function createDiskFile(hash: string, key: string, size: number): DiskFile {
  // `"hash":"key",`
  const indexSize = Buffer.byteLength(
    `${JSON.stringify(hash)}:${JSON.stringify(key)},`,
  );
  return { hash, size, indexSize };
}

/** Whether the file would be within the limit if it were the only one. */
function fitsAlone(state: StoreState, file: DiskFile): boolean {
  const indexBytes = EMPTY_INDEX_BYTES + file.indexSize;
  return state.manifestBytes + indexBytes + file.size <= state.maxDiskByteSize;
}

/** Whether all files fit, together with `file` and the stored index file. */
function fitsOnDisk(
  state: StoreState,
  file?: DiskFile,
  storedIndexBytes = state.storedIndexBytes,
): boolean {
  const indexBytes = Math.max(
    storedIndexBytes,
    state.indexBytes + (file?.indexSize ?? 0),
  );
  const fileBytes = state.fileBytes + (file?.size ?? 0);
  return state.manifestBytes + indexBytes + fileBytes <= state.maxDiskByteSize;
}

function addFile(state: StoreState, key: string, file: DiskFile): void {
  state.files.set(key, file);
  // Keeps the place of a key that was used while its write was pending.
  state.usage.add(key);
  state.fileBytes += file.size;
  state.indexBytes += file.indexSize;
}

function addLeftover(state: StoreState, path: string, size: number): void {
  state.leftovers.set(path, size);
  state.fileBytes += size;
}

function forgetLeftover(state: StoreState, path: string): void {
  state.fileBytes -= state.leftovers.get(path) ?? 0;
  state.leftovers.delete(path);
}

/** Mark an entry with a file or a pending write as the most recently used. */
function touchKey(state: StoreState, key: string): void {
  if (!state.usage.delete(key)) return;
  state.usage.add(key);
  // The next index write saves the order. Reads alone do not cause one.
  state.indexDirty = true;
}

/** Stop tracking the use of a key without a file and a pending write. */
function forgetUnusedKey(state: StoreState, key: string): void {
  if (state.files.has(key) || state.pendingWrites.has(key)) return;
  state.usage.delete(key);
}

/** Stop using the file of an entry. The file counts until it is deleted. */
function discardFile(state: StoreState, key: string): string | undefined {
  const file = state.files.get(key);
  if (!file) return undefined;
  state.files.delete(key);
  forgetUnusedKey(state, key);
  state.fileBytes -= file.size;
  state.indexBytes -= file.indexSize;
  const path = entryFilePath(state, file.hash);
  addLeftover(state, path, file.size);
  scheduleIndexWrite(state);
  return path;
}

// ─── Disk changes ─────────────────────────────────────────────────────────

/** Run a disk change after all earlier ones. */
function enqueue(
  state: StoreState,
  change: () => Promise<void>,
): Promise<void> {
  const done = state.diskQueue.then(change);
  state.diskQueue = done.catch(() => {});
  return done;
}

/** Delete a leftover. After a failure it stays listed for the next attempt. */
async function deleteLeftover(
  state: StoreState,
  path: string,
): Promise<boolean> {
  try {
    await state.deps.fs.remove(path);
    forgetLeftover(state, path);
    return true;
  } catch {
    return false;
  }
}

async function deleteLeftovers(state: StoreState): Promise<void> {
  for (const path of [...state.leftovers.keys()]) {
    await deleteLeftover(state, path);
  }
}

/** Find the least recently used file that was used before `incomingKey`. */
function findOldestKey(
  state: StoreState,
  incomingKey?: string,
): string | undefined {
  for (const key of state.usage) {
    if (key === incomingKey) break;
    if (state.files.has(key)) return key;
  }
  return undefined;
}

/**
 * Delete the least recently used files until `file` fits. Gives up when a
 * deletion fails, so that a broken disk does not cost all entries at once.
 * Files used more recently than the incoming entry stay.
 */
async function makeRoom(
  state: StoreState,
  incomingKey?: string,
  file?: DiskFile,
): Promise<boolean> {
  while (!fitsOnDisk(state, file)) {
    // The index file still lists deleted entries. Without them, `file` fits.
    if (fitsOnDisk(state, file, 0)) return rewriteIndex(state);
    const oldestKey = findOldestKey(state, incomingKey);
    if (oldestKey === undefined) return false;
    const path = discardFile(state, oldestKey);
    if (path && !(await deleteLeftover(state, path))) return false;
  }
  return true;
}

/** Write the latest value of an entry, unless it was deleted meanwhile. */
async function writePendingEntry(
  state: StoreState,
  key: string,
): Promise<void> {
  const pending = state.pendingWrites.get(key);
  if (!pending) return;
  const { file, data } = pending;
  const path = entryFilePath(state, file.hash);

  discardFile(state, key);
  await deleteLeftovers(state);
  if (await makeRoom(state, key, file)) {
    // An incomplete file is a leftover until the write succeeds.
    forgetLeftover(state, path);
    addLeftover(state, path, file.size);
    const written = await state.deps.fs.write(path, data).then(
      () => true,
      () => false,
    );
    if (written && state.pendingWrites.get(key) === pending) {
      forgetLeftover(state, path);
      addFile(state, key, file);
      scheduleIndexWrite(state);
    } else {
      await deleteLeftover(state, path);
    }
  }

  if (state.pendingWrites.get(key) === pending) {
    state.pendingWrites.delete(key);
    forgetUnusedKey(state, key);
  }
}

function removeFile(state: StoreState, key: string): void {
  discardFile(state, key);
  void enqueue(state, () => deleteLeftovers(state));
}

// ─── Disk reads ───────────────────────────────────────────────────────────

async function readEntryFile(
  state: StoreState,
  file: DiskFile,
): Promise<CacheEntry | undefined> {
  try {
    const raw = await state.deps.fs.read(entryFilePath(state, file.hash));
    return raw === undefined ? undefined : decodeEntry(raw);
  } catch {
    return undefined;
  }
}

/** Load an entry into memory, next to `neighbor` in the order of use. */
async function loadEntry(
  state: StoreState,
  key: string,
  file: DiskFile,
  neighbor: () => ListNode,
): Promise<CacheEntry | undefined> {
  const entry = await readEntryFile(state, file);
  state.pendingLoads.delete(key);

  const newer = state.entries.get(key) ?? state.pendingWrites.get(key);
  if (newer) return newer.value;
  // Deleted or evicted during the read.
  if (state.files.get(key) !== file) return undefined;
  if (!entry) {
    removeFile(state, key);
    return undefined;
  }

  const size = entry.body.byteLength;
  const node = createListEntry(key, entry, size);
  state.entries.set(key, node);
  listInsertFront(neighbor(), node);
  state.currentBytes += size;
  evictUntilUnderBudget(state);
  return entry;
}

function startLoad(
  state: StoreState,
  key: string,
  file: DiskFile,
  neighbor: () => ListNode,
): Promise<CacheEntry | undefined> {
  const load = loadEntry(state, key, file, neighbor);
  state.pendingLoads.set(key, load);
  return load;
}

// ─── Index file ───────────────────────────────────────────────────────────

/** Save the keys, least recently used first. */
async function writeIndex(state: StoreState): Promise<void> {
  if (!state.indexDirty) return;
  const index: Record<string, string> = {};
  for (const key of state.usage) {
    const file = state.files.get(key);
    if (file) index[file.hash] = key;
  }
  const data = JSON.stringify(index);
  const size = Buffer.byteLength(data);

  state.indexDirty = false;
  state.storedIndexBytes = Math.max(state.storedIndexBytes, size);
  try {
    await state.deps.fs.write(state.indexPath, data);
    state.storedIndexBytes = size;
  } catch (error) {
    state.indexDirty = true;
    throw error;
  }
}

/** Write the index now, to free the space of entries it no longer needs. */
async function rewriteIndex(state: StoreState): Promise<boolean> {
  state.indexDirty = true;
  return writeIndex(state).then(
    () => true,
    () => false,
  );
}

function scheduleIndexWrite(state: StoreState): void {
  state.indexDirty = true;
  if (state.indexTimer) return;
  state.indexTimer = state.deps.clock.setTimeout(() => {
    state.indexTimer = undefined;
    enqueue(state, () => writeIndex(state)).catch(() => {});
  }, 1000) as unknown as ReturnType<typeof setTimeout>;
}

function clearIndexTimer(state: StoreState): void {
  if (!state.indexTimer) return;
  (state.indexTimer as unknown as TimerHandle).clear();
  state.indexTimer = undefined;
}

// ─── Build directory lifecycle ────────────────────────────────────────────

function parseBuildIds(raw: string | undefined): string[] {
  try {
    const { buildIds } = JSON.parse(raw ?? '');
    return buildIds.filter((id: unknown) => typeof id === 'string' && id);
  } catch {
    return [];
  }
}

/**
 * Delete old builds and save the build list. Returns false when the limit is
 * too small for any entry. No cache files are kept then.
 */
async function vacuumOldBuilds(state: StoreState): Promise<boolean> {
  const manifestPath = join(state.cacheDir, 'manifest.json');
  const raw = await state.deps.fs.read(manifestPath);

  const buildIds = [state.buildId];
  for (const oldId of parseBuildIds(raw)) {
    if (oldId === state.buildId) continue;
    try {
      await state.deps.fs.removeDir(join(state.cacheDir, oldId));
    } catch {
      // Try again on the next start.
      buildIds.push(oldId);
    }
  }

  const manifest = JSON.stringify({ buildIds });
  state.manifestBytes = Buffer.byteLength(manifest);
  if (state.manifestBytes + EMPTY_INDEX_BYTES > state.maxDiskByteSize) {
    try {
      await state.deps.fs.removeDir(join(state.cacheDir, state.buildId));
      // The stored list is still needed while old builds remain.
      if (buildIds.length === 1) await state.deps.fs.remove(manifestPath);
    } catch {
      // Try again on the next start.
    }
    return false;
  }

  await state.deps.fs.mkdir(state.cacheDir);
  // An interrupted write would lose track of old builds, so avoid it.
  if (manifest !== raw) await state.deps.fs.write(manifestPath, manifest);
  return true;
}

/** Read the index as pairs of hash and key. Unusable content counts as empty. */
function parseIndex(raw: string | undefined): [string, string][] {
  try {
    return Object.entries<unknown>(JSON.parse(raw ?? '')).filter(
      (pair): pair is [string, string] => typeof pair[1] === 'string',
    );
  } catch {
    return [];
  }
}

async function initFromDisk(state: StoreState): Promise<void> {
  if (!(await vacuumOldBuilds(state))) return;
  await state.deps.fs.mkdir(state.entriesDir);

  const raw = await state.deps.fs.read(state.indexPath);
  state.storedIndexBytes = Buffer.byteLength(raw ?? '');
  const sizes = new Map(
    (await state.deps.fs.list(state.entriesDir)).map(({ name, size }) => [
      join(state.entriesDir, name),
      size,
    ]),
  );

  for (const [hash, key] of parseIndex(raw)) {
    const path = entryFilePath(state, hash);
    const size = sizes.get(path);
    if (size === undefined || state.files.has(key)) continue;
    addFile(state, key, createDiskFile(hash, key, size));
    sizes.delete(path);
  }
  // Without a key, a file can neither be found nor expired.
  for (const [path, size] of sizes) addLeftover(state, path, size);

  void enqueue(state, async () => {
    await deleteLeftovers(state);
    await makeRoom(state);
  });
  state.ready = true;

  if (state.warmOnInit) void warmCacheFromDisk(state);
}

/** Load entries until memory is full, starting with the most recently used. */
async function warmCacheFromDisk(state: StoreState): Promise<void> {
  const BATCH_SIZE = 8;
  const keys = [...state.usage].reverse();

  for (let i = 0; i < keys.length; i += BATCH_SIZE) {
    if (state.currentBytes >= state.maxByteSize) break;

    const batch: Promise<CacheEntry | undefined>[] = [];
    for (const key of keys.slice(i, i + BATCH_SIZE)) {
      const file = state.files.get(key);
      if (!file || state.entries.has(key) || state.pendingLoads.has(key)) {
        continue;
      }
      batch.push(startLoad(state, key, file, () => state.tail.older));
    }

    await Promise.all(batch);
  }
}

async function ensureReady(state: StoreState): Promise<void> {
  if (state.ready !== true) await state.ready;
}

// ─── Public factory ───────────────────────────────────────────────────────

/** Create a persistent two-tier LRU cache (L1 memory + L2 disk). */
export function createCacheStore(
  options: StoreOptions,
  deps: StoreDeps = defaultDeps(),
): CacheStore {
  const head = createListSentinel();
  const tail = createListSentinel();
  head.newer = tail;
  tail.older = head;

  const state: StoreState = {
    entries: new Map(),
    head,
    tail,
    currentBytes: 0,
    maxByteSize: options.maxByteSize,
    maxDiskByteSize: options.maxDiskByteSize,
    cacheDir: options.cacheDir,
    buildId: options.buildId,
    warmOnInit: options.warmOnInit,
    entriesDir: join(options.cacheDir, options.buildId, 'entries'),
    indexPath: join(options.cacheDir, options.buildId, 'index.json'),
    files: new Map(),
    usage: new Set(),
    leftovers: new Map(),
    fileBytes: 0,
    indexBytes: EMPTY_INDEX_BYTES,
    storedIndexBytes: 0,
    manifestBytes: 0,
    indexDirty: false,
    indexTimer: undefined,
    pendingWrites: new Map(),
    diskQueue: Promise.resolve(),
    pendingLoads: new Map(),
    isMemoryOnly: false,
    ready: true,
    deps,
  };

  state.ready = initFromDisk(state).catch((error: unknown) => {
    state.isMemoryOnly = true;
    console.error('Cache directory failed, using memory only:', error);
  });

  return {
    async get(key) {
      await ensureReady(state);
      touchKey(state, key);
      const node = state.entries.get(key);
      if (node) {
        listMoveToFront(state.head, node);
        return node.value;
      }
      const pending = state.pendingWrites.get(key);
      if (pending) return pending.value;
      const inflight = state.pendingLoads.get(key);
      if (inflight) return inflight;
      const file = state.files.get(key);
      if (!file) return undefined;
      return startLoad(state, key, file, () => state.head);
    },

    async set(key, value) {
      await ensureReady(state);
      const size = value.body.byteLength;
      if (size > state.maxByteSize) return;

      const data = encodeEntry(value);
      const file = createDiskFile(
        state.deps.hash(key),
        key,
        Buffer.byteLength(data),
      );
      if (!fitsAlone(state, file)) return;

      const existing = state.entries.get(key);
      if (existing) {
        existing.value = value;
        state.currentBytes = state.currentBytes - existing.size + size;
        existing.size = size;
        listMoveToFront(state.head, existing);
      } else {
        const node = createListEntry(key, value, size);
        state.entries.set(key, node);
        listInsertFront(state.head, node);
        state.currentBytes += size;
      }

      evictUntilUnderBudget(state);
      if (state.isMemoryOnly) return;

      state.pendingWrites.set(key, { value, data, file });
      state.usage.delete(key);
      state.usage.add(key);
      void enqueue(state, () => writePendingEntry(state, key));
    },

    async delete(key) {
      await ensureReady(state);
      const node = state.entries.get(key);
      if (node) {
        listDetach(node);
        state.entries.delete(key);
        state.currentBytes -= node.size;
      }
      state.pendingWrites.delete(key);
      forgetUnusedKey(state, key);
      removeFile(state, key);
    },

    async keys() {
      await ensureReady(state);
      return new Set([
        ...state.entries.keys(),
        ...state.pendingWrites.keys(),
        ...state.files.keys(),
      ]);
    },

    async save() {
      await state.diskQueue;
      clearIndexTimer(state);
      await enqueue(state, () => writeIndex(state));
    },

    async destroy() {
      await this.save().catch(() => {});
    },
  };
}

// ─── Test-only exports ────────────────────────────────────────────────────

/** @internal Exposed only for unit tests. Do not use. */
export const __test__ = {
  createListSentinel,
  createListEntry,
  listInsertFront,
  listDetach,
  listMoveToFront,
  encodeEntry,
  decodeEntry,
};
