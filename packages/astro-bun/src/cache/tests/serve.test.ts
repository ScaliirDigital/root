import { describe, expect, mock, spyOn, test } from 'bun:test';
import { __test__, createCacheServer } from '../serve.ts';
import { BUILD_ID, CACHE_DIR, fakeDeps } from './fakes.ts';

const IMAGE_ROUTE = '/_image';

const baseEntry = {
  body: new Uint8Array(),
  headers: [],
  status: 200,
  cachedAt: 1000,
  sMaxAge: 60,
  swr: 30,
};

/** Create a request for a path or a full URL. */
function req(path: string) {
  return new Request(new URL(path, 'http://localhost').href);
}

function makeOrigin(
  headers: Record<string, string> = {},
  body = 'ok',
  status = 200,
) {
  return mock(async (_request: Request) => {
    return new Response(body, { status, headers });
  });
}

function makeServer(
  origin: (r: Request) => Promise<Response>,
  deps = fakeDeps(),
  isStorable: (response: Response) => boolean = () => true,
  { maxByteSize = 1024 * 1024, maxDiskByteSize = 1024 * 1024 } = {},
) {
  return {
    server: createCacheServer(
      {
        origin,
        isStorable,
        maxByteSize,
        maxDiskByteSize,
        cacheDir: CACHE_DIR,
        buildId: BUILD_ID,
        warmOnInit: false,
        imageEndpointRoute: IMAGE_ROUTE,
      },
      deps,
    ),
    deps,
  };
}

type Server = ReturnType<typeof makeServer>['server'];

/** Request a key and return the cache status once the body has arrived. */
async function readStatus(server: Server, key: string) {
  const response = await server(req(key), key);
  await response.text();
  return response.headers.get('x-astro-cache');
}

function countFileBytes(files: Map<string, string>): number {
  return [...files.values()].reduce((sum, data) => sum + data.length, 0);
}

describe('Cache', () => {
  describe('directive', () => {
    describe('read', () => {
      test('finds the shared max age among other directives', () => {
        expect(__test__.parseDirective('public, s-maxage=60', 's-maxage')).toBe(
          60,
        );
      });

      test('finds the stale window', () => {
        expect(
          __test__.parseDirective(
            's-maxage=60, stale-while-revalidate=300',
            'stale-while-revalidate',
          ),
        ).toBe(300);
      });

      test('ignores case', () => {
        expect(__test__.parseDirective('S-MAXAGE=42', 's-maxage')).toBe(42);
      });

      test('returns nothing when the directive is absent', () => {
        expect(
          __test__.parseDirective('public, max-age=60', 's-maxage'),
        ).toBeUndefined();
      });

      test('accepts spaces around the equals sign', () => {
        expect(__test__.parseDirective('s-maxage = 60', 's-maxage')).toBe(60);
      });

      test('returns nothing for an empty header', () => {
        expect(__test__.parseDirective('', 's-maxage')).toBeUndefined();
      });
    });
  });

  describe('response', () => {
    describe('select', () => {
      test('accepts a response with a shared max age', () => {
        const entry = __test__.extractCacheableEntry(
          [['cache-control', 's-maxage=60']],
          200,
          new Uint8Array([1, 2]),
          12345,
        );
        expect(entry).toBeDefined();
        expect(entry?.sMaxAge).toBe(60);
        expect(entry?.swr).toBe(0);
        expect(entry?.cachedAt).toBe(12345);
        expect(entry?.status).toBe(200);
      });

      test('keeps the stale window', () => {
        const entry = __test__.extractCacheableEntry(
          [['cache-control', 's-maxage=60, stale-while-revalidate=120']],
          200,
          new Uint8Array(),
          0,
        );
        expect(entry?.swr).toBe(120);
      });

      test('rejects a response without a shared max age', () => {
        const entry = __test__.extractCacheableEntry(
          [['cache-control', 'max-age=60']],
          200,
          new Uint8Array(),
          0,
        );
        expect(entry).toBeUndefined();
      });

      test('rejects a shared max age of zero', () => {
        const entry = __test__.extractCacheableEntry(
          [['cache-control', 's-maxage=0']],
          200,
          new Uint8Array(),
          0,
        );
        expect(entry).toBeUndefined();
      });

      test('rejects a response without a cache header', () => {
        const entry = __test__.extractCacheableEntry(
          [['content-type', 'text/html']],
          200,
          new Uint8Array(),
          0,
        );
        expect(entry).toBeUndefined();
      });
    });

    describe('restore', () => {
      test('keeps the status, headers and body and adds the cache status', async () => {
        const res = __test__.responseFromEntry(
          {
            body: new Uint8Array([104, 105]), // "hi"
            headers: [['content-type', 'text/plain']],
            status: 201,
            cachedAt: 0,
            sMaxAge: 60,
            swr: 0,
          },
          'HIT',
        );
        expect(res.status).toBe(201);
        expect(res.headers.get('content-type')).toBe('text/plain');
        expect(res.headers.get('x-astro-cache')).toBe('HIT');
        expect(await res.text()).toBe('hi');
      });
    });
  });

  describe('image request', () => {
    describe('recognize', () => {
      test('matches the exact image route', () => {
        expect(__test__.isImageEndpointKey('/_image', '/_image')).toBe(true);
      });

      test('matches the image route with a query', () => {
        expect(
          __test__.isImageEndpointKey('/_image?href=foo.png', '/_image'),
        ).toBe(true);
      });

      test('matches the image route of a host', () => {
        const keys = [
          'https://site.example/_image',
          'http://localhost:4321/_image?href=foo.png',
          'http://localhost/_image?href=foo.png#x-forwarded-proto=https',
        ];
        for (const key of keys) {
          expect(__test__.isImageEndpointKey(key, '/_image'), key).toBe(true);
        }
      });

      test('rejects a different route', () => {
        expect(__test__.isImageEndpointKey('/page', '/_image')).toBe(false);
      });

      test('rejects a longer route with the same prefix', () => {
        expect(__test__.isImageEndpointKey('/_imagery', '/_image')).toBe(false);
      });
    });
  });

  describe('image lifetime', () => {
    describe('override', () => {
      test('replaces the existing cache header', () => {
        const headers: [string, string][] = [
          ['content-type', 'image/png'],
          ['cache-control', 'public, max-age=31536000'],
        ];
        __test__.overrideImageCacheControl(headers);
        expect(headers[1]?.[1]).toContain('s-maxage=31536000');
        expect(headers[1]?.[1]).toContain('stale-while-revalidate');
      });

      test('leaves headers without a cache header unchanged', () => {
        const headers: [string, string][] = [['content-type', 'image/png']];
        __test__.overrideImageCacheControl(headers);
        expect(headers).toEqual([['content-type', 'image/png']]);
      });
    });
  });

  describe('entry age', () => {
    describe('judge', () => {
      test('reports a miss without an entry', () => {
        expect(__test__.classifyEntry(undefined, 0)).toEqual({
          status: 'miss',
        });
      });

      test('reports a hit within the fresh window', () => {
        const decision = __test__.classifyEntry(baseEntry, 1000 + 30_000);
        expect(decision.status).toBe('hit');
      });

      test('reports a hit at the moment of storage', () => {
        const decision = __test__.classifyEntry(baseEntry, 1000);
        expect(decision.status).toBe('hit');
      });

      test('reports a stale entry within the stale window', () => {
        // 60s fresh, 30s swr → stale at 61s, expired at 91s
        const decision = __test__.classifyEntry(baseEntry, 1000 + 61_000);
        expect(decision.status).toBe('stale');
      });

      test('reports an expired entry beyond the stale window', () => {
        const decision = __test__.classifyEntry(baseEntry, 1000 + 100_000);
        expect(decision.status).toBe('expired');
      });

      test('reports an expired entry when there is no stale window', () => {
        const noSwr = { ...baseEntry, swr: 0 };
        const decision = __test__.classifyEntry(noSwr, 1000 + 61_000);
        expect(decision.status).toBe('expired');
      });
    });
  });

  describe('page', () => {
    describe('serve', () => {
      test('renders the page on a miss', async () => {
        const origin = makeOrigin();
        const { server } = makeServer(origin);
        const res = await server(req('/page'), '/page');
        expect(origin).toHaveBeenCalledTimes(1);
        expect(res.status).toBe(200);
        expect(res.headers.get('x-astro-cache')).toBe('MISS');
        expect(await res.text()).toBe('ok');
      });

      test('answers the second request from the cache', async () => {
        const origin = makeOrigin({ 'cache-control': 's-maxage=60' }, 'cached');
        const { server } = makeServer(origin);
        const first = await server(req('/page'), '/page');
        await first.text(); // drain → entry populated

        const second = await server(req('/page'), '/page');
        expect(origin).toHaveBeenCalledTimes(1);
        expect(second.headers.get('x-astro-cache')).toBe('HIT');
        expect(await second.text()).toBe('cached');
      });

      test('never stores a response without a shared max age', async () => {
        const origin = makeOrigin({ 'cache-control': 'max-age=60' }, 'nope');
        const { server } = makeServer(origin);
        await (await server(req('/page'), '/page')).text();
        await (await server(req('/page'), '/page')).text();
        expect(origin).toHaveBeenCalledTimes(2);
      });

      test('never stores a response with a shared max age of zero', async () => {
        const origin = makeOrigin({ 'cache-control': 's-maxage=0' }, 'zero');
        const { server } = makeServer(origin);
        await (await server(req('/page'), '/page')).text();
        await (await server(req('/page'), '/page')).text();
        expect(origin).toHaveBeenCalledTimes(2);
      });

      test('never stores a response that the server excludes', async () => {
        const origin = makeOrigin(
          { 'cache-control': 's-maxage=60' },
          'excluded',
        );
        const { server } = makeServer(origin, fakeDeps(), () => false);

        for (let i = 0; i < 2; i++) {
          const response = await server(req('/page'), '/page');
          expect(response.headers.get('x-astro-cache')).toBe('BYPASS');
          expect(await response.text()).toBe('excluded');
        }
        expect(origin).toHaveBeenCalledTimes(2);
      });

      test('never stores a response that sets a cookie', async () => {
        let renders = 0;
        const origin = mock(async () => {
          const visitor = String(++renders);
          return new Response(visitor, {
            headers: {
              'Cache-Control': 's-maxage=60',
              'Set-Cookie': `visitor=${visitor}`,
            },
          });
        });
        const { server } = makeServer(origin);
        const load = async () => {
          const response = await server(req('/page'), '/page');
          const [cookie] = response.headers.getSetCookie();
          return [cookie, await response.text()];
        };

        const concurrent = await Promise.all([load(), load()]);
        const later = await load();

        expect([...concurrent, later]).toEqual([
          ['visitor=1', '1'],
          ['visitor=2', '2'],
          ['visitor=3', '3'],
        ]);
      });

      test('renders again after a failed render', async () => {
        let n = 0;
        const origin = mock(async (_r: Request) => {
          n++;
          if (n === 1) throw new Error('render failed');
          return new Response('v2', {
            headers: { 'cache-control': 's-maxage=60' },
          });
        });
        const { server } = makeServer(origin);

        await expect(server(req('/page'), '/page')).rejects.toThrow(
          'render failed',
        );
        // An unhandled rejection would surface here and fail the test.
        await new Promise((r) => setImmediate(r));

        const second = await server(req('/page'), '/page');
        expect(await second.text()).toBe('v2');
        expect(origin).toHaveBeenCalledTimes(2);
      });

      test('serves a page above the disk limit without storing it', async () => {
        const origin = makeOrigin({ 'cache-control': 's-maxage=60' }, 'large');
        const { server } = makeServer(origin, fakeDeps(), () => true, {
          maxDiskByteSize: 100,
        });

        for (let i = 0; i < 2; i++) {
          const response = await server(req('/page'), '/page');
          expect(response.headers.get('x-astro-cache')).toBe('MISS');
          expect(await response.text()).toBe('large');
          // Let the render finish, or the next request would share it.
          await new Promise((r) => setImmediate(r));
        }
        expect(origin).toHaveBeenCalledTimes(2);
      });

      test('writes no files with a disk limit of zero', async () => {
        const origin = makeOrigin({ 'cache-control': 's-maxage=60' }, 'page');
        const { server, deps } = makeServer(origin, fakeDeps(), () => true, {
          maxDiskByteSize: 0,
        });

        const response = await server(req('/page'), '/page');
        expect(response.headers.get('x-astro-cache')).toBe('MISS');
        expect(await response.text()).toBe('page');
        await server.shutdown();

        expect(deps.fs.files.size).toBe(0);
      });

      test('keeps pages of many hosts within the memory and disk limits', async () => {
        const body = 'page';
        const origin = makeOrigin({ 'cache-control': 's-maxage=60' }, body);
        const maxDiskByteSize = 5000;
        const deps = fakeDeps();
        const { server } = makeServer(origin, deps, () => true, {
          maxByteSize: 3 * body.length,
          maxDiskByteSize,
        });
        const keyOf = (host: number) => `https://host-${host}.example/page`;

        for (let host = 1; host <= 50; host++) {
          expect(await readStatus(server, keyOf(host))).toBe('MISS');
          await server.shutdown();
          expect(
            countFileBytes(deps.fs.files),
            `host ${host}`,
          ).toBeLessThanOrEqual(maxDiskByteSize);
        }

        const read = spyOn(deps.fs, 'read');
        for (const host of [48, 49, 50]) {
          expect(await readStatus(server, keyOf(host))).toBe('HIT');
        }
        expect(read).not.toHaveBeenCalled();

        expect(await readStatus(server, keyOf(47))).toBe('HIT');
        expect(read).toHaveBeenCalledTimes(1);

        expect(await readStatus(server, keyOf(1))).toBe('MISS');
      });
    });

    describe('revalidate', () => {
      test('serves the stale page and renders a new one in the background', async () => {
        let n = 0;
        const origin = mock(async (_r: Request) => {
          n++;
          return new Response(`v${n}`, {
            status: 200,
            headers: {
              'cache-control': 's-maxage=60, stale-while-revalidate=600',
            },
          });
        });
        const deps = fakeDeps(1_000_000);
        const { server } = makeServer(origin, deps);

        await (await server(req('/page'), '/page')).text();
        expect(origin).toHaveBeenCalledTimes(1);

        // Move into SWR window: past s-maxage (60s) but within swr (600s)
        deps.clock.advance(61_000);

        const stale = await server(req('/page'), '/page');
        expect(stale.headers.get('x-astro-cache')).toBe('STALE');
        expect(await stale.text()).toBe('v1');
        expect(origin).toHaveBeenCalledTimes(2); // background fired

        // Allow microtasks to settle so revalidation finishes writing.
        await new Promise((r) => setImmediate(r));
        await new Promise((r) => setImmediate(r));

        // Subsequent request: cached entry was rewritten with cachedAt=now,
        // so it's a fresh HIT.
        const fresh = await server(req('/page'), '/page');
        expect(fresh.headers.get('x-astro-cache')).toBe('HIT');
        expect(await fresh.text()).toBe('v2');
        expect(origin).toHaveBeenCalledTimes(2);
      });

      test('renders once for concurrent stale requests', async () => {
        let n = 0;
        const origin = mock(async (_r: Request) => {
          n++;
          return new Response(`v${n}`, {
            status: 200,
            headers: {
              'cache-control': 's-maxage=60, stale-while-revalidate=600',
            },
          });
        });
        const deps = fakeDeps(1_000_000);
        const { server } = makeServer(origin, deps);

        await (await server(req('/page'), '/page')).text();
        deps.clock.advance(61_000);

        await Promise.all([
          server(req('/page'), '/page').then((r) => r.text()),
          server(req('/page'), '/page').then((r) => r.text()),
          server(req('/page'), '/page').then((r) => r.text()),
        ]);

        // 1 initial + 1 background revalidation.
        expect(origin).toHaveBeenCalledTimes(2);
      });

      test('renders again and replaces the entry beyond the stale window', async () => {
        let n = 0;
        const origin = mock(async (_r: Request) => {
          n++;
          return new Response(`v${n}`, {
            status: 200,
            headers: {
              'cache-control': 's-maxage=60, stale-while-revalidate=30',
            },
          });
        });
        const deps = fakeDeps(1_000_000);
        const { server } = makeServer(origin, deps);

        await (await server(req('/page'), '/page')).text();
        deps.clock.advance(91_000); // past s-maxage(60) + swr(30) = 90s

        const res = await server(req('/page'), '/page');
        expect(res.headers.get('x-astro-cache')).toBe('MISS');
        expect(await res.text()).toBe('v2');
        expect(origin).toHaveBeenCalledTimes(2);
      });

      test('keeps serving the stale page when rendering fails', async () => {
        let n = 0;
        const origin = mock((_r: Request) => {
          n++;
          // First call (initial populate) succeeds; second (revalidation) rejects.
          if (n === 2) return Promise.reject(new Error('revalidation boom'));
          return Promise.resolve(
            new Response('v1', {
              status: 200,
              headers: {
                'cache-control': 's-maxage=60, stale-while-revalidate=600',
              },
            }),
          );
        });
        const deps = fakeDeps(1_000_000);
        const { server } = makeServer(origin, deps);

        await (await server(req('/page'), '/page')).text();
        deps.clock.advance(61_000); // into SWR window

        // Should not throw despite the failing revalidation
        const stale = await server(req('/page'), '/page');
        expect(stale.headers.get('x-astro-cache')).toBe('STALE');
        expect(await stale.text()).toBe('v1');

        // Allow the rejection to surface and the .catch to swallow it.
        await new Promise((r) => setImmediate(r));
        await new Promise((r) => setImmediate(r));

        // The cached entry is still serveable as stale (revalidation failed silently).
        const stillStale = await server(req('/page'), '/page');
        expect(stillStale.headers.get('x-astro-cache')).toBe('STALE');
      });
    });
  });

  describe('render', () => {
    describe('share', () => {
      test('renders once for concurrent requests to the same page', async () => {
        let n = 0;
        const origin = mock(async (_r: Request) => {
          n++;
          return new Response(`v${n}`, {
            status: 200,
            headers: { 'cache-control': 's-maxage=60' },
          });
        });
        const { server } = makeServer(origin);

        const [a, b] = await Promise.all([
          server(req('/page'), '/page'),
          server(req('/page'), '/page'),
        ]);

        expect(origin).toHaveBeenCalledTimes(1);
        expect(await a.text()).toBe('v1');
        expect(await b.text()).toBe('v1');
      });

      test('bypasses the cache for a waiting request when the response cannot be stored', async () => {
        let n = 0;
        const origin = mock(async (_r: Request) => {
          n++;
          // small delay so both gets land before first response is processed
          await new Promise((r) => setImmediate(r));
          return new Response(`v${n}`, {
            status: 200,
            headers: { 'cache-control': 'max-age=60' },
          });
        });
        const { server } = makeServer(origin);

        const [a, b] = await Promise.all([
          server(req('/page'), '/page'),
          server(req('/page'), '/page'),
        ]);

        const aText = await a.text();
        const bText = await b.text();
        expect(aText).toMatch(/v\d/);
        expect(bText).toMatch(/v\d/);
        // Second caller waits for first then sees not-cacheable result → BYPASS.
        const statuses = [
          a.headers.get('x-astro-cache'),
          b.headers.get('x-astro-cache'),
        ];
        expect(statuses).toContain('MISS');
        expect(statuses).toContain('BYPASS');
        expect(origin).toHaveBeenCalledTimes(2);
      });

      test('renders different query strings separately', async () => {
        const origin = mock(
          async (request: Request) =>
            new Response(new URL(request.url).search, {
              headers: { 'cache-control': 's-maxage=60' },
            }),
        );
        const { server } = makeServer(origin);
        const keys = ['/blog?page=1', '/blog?page=2'];

        const bodies = await Promise.all(
          [...keys, ...keys].map(async (key) =>
            (await server(req(key), key)).text(),
          ),
        );

        expect(bodies).toEqual(['?page=1', '?page=2', '?page=1', '?page=2']);
        expect(origin).toHaveBeenCalledTimes(2);
      });
    });
  });

  describe('image', () => {
    describe('serve', () => {
      test('stores an image that only has a browser max age', async () => {
        const origin = makeOrigin(
          { 'cache-control': 'public, max-age=31536000' },
          'png-bytes',
        );
        const { server } = makeServer(origin);
        const key = '/_image?href=foo.png&w=100';

        await (await server(req(key), key)).text();
        const second = await server(req(key), key);
        expect(origin).toHaveBeenCalledTimes(1);
        expect(second.headers.get('x-astro-cache')).toBe('HIT');
        expect(await second.text()).toBe('png-bytes');
      });

      test('does not store a page that only has a browser max age', async () => {
        const origin = makeOrigin(
          { 'cache-control': 'public, max-age=31536000' },
          'page',
        );
        const { server } = makeServer(origin);
        await (await server(req('/page'), '/page')).text();
        await (await server(req('/page'), '/page')).text();
        expect(origin).toHaveBeenCalledTimes(2);
      });

      test('renders an image without a cache header', async () => {
        const origin = makeOrigin({}, 'png');
        const { server } = makeServer(origin);
        const key = '/_image?href=foo.png';
        const res = await server(req(key), key);
        await res.text();
        // Not cacheable (no s-maxage, no cache-control at all)
        expect(origin).toHaveBeenCalledTimes(1);
      });

      test('stores each image query separately', async () => {
        let n = 0;
        const origin = mock(async (_r: Request) => {
          n++;
          return new Response(`img-${n}`, {
            status: 200,
            headers: { 'cache-control': 'public, max-age=31536000' },
          });
        });
        const { server } = makeServer(origin);

        const k1 = '/_image?href=a.png&w=100';
        const k2 = '/_image?href=b.png&w=200';
        await (await server(req(k1), k1)).text();
        await (await server(req(k2), k2)).text();
        expect(origin).toHaveBeenCalledTimes(2);

        const h1 = await server(req(k1), k1);
        const h2 = await server(req(k2), k2);
        expect(h1.headers.get('x-astro-cache')).toBe('HIT');
        expect(h2.headers.get('x-astro-cache')).toBe('HIT');
        expect(await h1.text()).toBe('img-1');
        expect(await h2.text()).toBe('img-2');
        expect(origin).toHaveBeenCalledTimes(2);
      });

      test('keeps many image variants within the disk limit', async () => {
        const origin = makeOrigin({ 'cache-control': 'max-age=60' }, 'image');
        const limit = 5000;
        const deps = fakeDeps();
        const { server } = makeServer(origin, deps, () => true, {
          maxDiskByteSize: limit,
        });
        const keyOf = (width: number) => `/_image?href=a.png&w=${width}`;

        for (let width = 1; width <= 50; width++) {
          await readStatus(server, keyOf(width));
          await readStatus(server, keyOf(1));
          await server.shutdown();
          expect(
            countFileBytes(deps.fs.files),
            `width ${width}`,
          ).toBeLessThanOrEqual(limit);
        }

        // A new server has nothing in memory, so its hits come from disk.
        const { server: restarted } = makeServer(origin, deps, () => true, {
          maxDiskByteSize: limit,
        });
        expect(await readStatus(restarted, keyOf(1))).toBe('HIT');
        expect(await readStatus(restarted, keyOf(50))).toBe('HIT');
        expect(await readStatus(restarted, keyOf(2))).toBe('MISS');
      });
    });
  });

  describe('entry', () => {
    describe('expire', () => {
      test('removes a single page', async () => {
        const origin = makeOrigin({ 'cache-control': 's-maxage=60' }, 'page');
        const { server } = makeServer(origin);
        await (await server(req('/page'), '/page')).text();
        expect(
          (await server(req('/page'), '/page')).headers.get('x-astro-cache'),
        ).toBe('HIT');

        await server.cache.expire('/page');
        const after = await server(req('/page'), '/page');
        expect(after.headers.get('x-astro-cache')).toBe('MISS');
      });

      test('removes all pages and keeps images', async () => {
        const origin = mock(async (r: Request) => {
          const url = new URL(r.url);
          if (url.pathname === IMAGE_ROUTE) {
            return new Response('img', {
              status: 200,
              headers: { 'cache-control': 'public, max-age=31536000' },
            });
          }
          return new Response('page', {
            status: 200,
            headers: { 'cache-control': 's-maxage=60' },
          });
        });
        const { server } = makeServer(origin);

        const imgKey = '/_image?href=x.png';
        await (await server(req('/page'), '/page')).text();
        await (await server(req(imgKey), imgKey)).text();

        await server.cache.expireAll();

        expect(
          (await server(req('/page'), '/page')).headers.get('x-astro-cache'),
        ).toBe('MISS');
        expect(
          (await server(req(imgKey), imgKey)).headers.get('x-astro-cache'),
        ).toBe('HIT');
      });

      test('removes a path for all hosts and queries', async () => {
        const origin = makeOrigin({ 'cache-control': 's-maxage=60' }, 'page');
        const { server } = makeServer(origin);
        const variants = [
          'http://localhost/blog',
          'https://site.example/blog?page=1',
          'https://site.example:8443/%62log?page=2',
          'http://localhost/blog#x-forwarded-host=site.example',
        ];
        const others = [
          'https://site.example/blog/post',
          'https://site.example/blog%3Fpage=2',
        ];
        for (const key of [...variants, ...others])
          await readStatus(server, key);

        await server.cache.expire('/blog');

        for (const key of variants) {
          expect(await readStatus(server, key), key).toBe('MISS');
        }
        for (const key of others) {
          expect(await readStatus(server, key), key).toBe('HIT');
        }
      });

      test('removes all images with the image route', async () => {
        const origin = makeOrigin({ 'cache-control': 'max-age=60' }, 'image');
        const { server } = makeServer(origin);
        const key = '/_image?href=a.png';
        await readStatus(server, key);

        await server.cache.expire(IMAGE_ROUTE);

        expect(await readStatus(server, key)).toBe('MISS');
      });

      test('removes stored entries right after a restart', async () => {
        const calls = [
          (server: Server) => server.cache.expire('/page'),
          (server: Server) => server.cache.expireAll(),
        ];
        for (const expire of calls) {
          const origin = makeOrigin({ 'cache-control': 's-maxage=60' }, 'page');
          const deps = fakeDeps();
          const { server: stopped } = makeServer(origin, deps);
          await readStatus(stopped, '/page');
          await stopped.shutdown();

          const { server } = makeServer(origin, deps);
          await expire(server);

          expect(await readStatus(server, '/page')).toBe('MISS');
        }
      });

      test('removes a page when its file cannot be deleted', async () => {
        const origin = makeOrigin({ 'cache-control': 's-maxage=60' }, 'page');
        const { server, deps } = makeServer(origin);
        await readStatus(server, '/page');
        await server.shutdown();
        deps.fs.failOnce('remove');

        await server.cache.expire('/page');

        expect(await readStatus(server, '/page')).toBe('MISS');
      });
    });
  });

  describe('server', () => {
    describe('shut down', () => {
      test('writes the index', async () => {
        const origin = makeOrigin({ 'cache-control': 's-maxage=60' }, 'page');
        const { server, deps } = makeServer(origin);
        await (await server(req('/page'), '/page')).text();
        await server.shutdown();
        // After shutdown the index file should exist in the fake fs.
        const indexPath = `${CACHE_DIR}/${BUILD_ID}/index.json`;
        expect(await deps.fs.read(indexPath)).toBeDefined();
      });
    });
  });
});
