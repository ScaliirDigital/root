import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { bundleServer, startServer, stopServers } from './fixture.ts';

const CACHE_MODULE = join(import.meta.dir, '..', 'src', 'cache', 'index.ts');

/**
 * Modules that exist only inside an Astro build. A page returns the URL that it
 * was rendered for, and an image only the path and the query. `X-Render` holds
 * the number of the render.
 */
function astroModules(imagesDependOnHost: boolean) {
  return {
    'virtual:@scale.digital/astro-bun/config': `
      export default {
        cache: {
          maxByteSize: 1024 * 1024,
          maxDiskByteSize: 1024 * 1024,
          warmOnInit: false,
        },
        imageEndpointRoute: '/_image',
        imagesDependOnHost: ${imagesDependOnHost},
        host: '127.0.0.1',
        port: 0,
      };
    `,
    'astro/env/setup': 'export function setGetEnv() {}',
    'astro/app/entrypoint': `
      import { unstable_expirePath } from ${JSON.stringify(CACHE_MODULE)};

      const cacheControls = {
        '/_image': 'public, max-age=60',
        '/stale': 's-maxage=1, stale-while-revalidate=60',
      };
      let renders = 0;

      export function createApp() {
        return {
          adapterLogger: { info() {}, options: {} },
          getAllowedDomains() {},
          match() {},
          async render(request) {
            const { href, pathname, search, searchParams } = new URL(request.url);
            if (pathname === '/expire') {
              await unstable_expirePath(searchParams.get('path'));
              return new Response();
            }

            const render = String(++renders);
            // Keep the render running until all concurrent requests wait for it.
            if (pathname === '/slow') await Bun.sleep(100);
            return new Response(pathname === '/_image' ? pathname + search : href, {
              headers: {
                'Cache-Control': cacheControls[pathname] ?? 's-maxage=60',
                'X-Render': render,
              },
            });
          },
        };
      }
    `,
  };
}

const HOST = 'site.example';

let root: string;
let sharedImages: string;
let separateImages: string;

type Target = {
  /** Value of the `Host` header. */
  host?: string;
  /** Origin of the server that receives the request. */
  server?: string;
};

function request(
  path: string,
  { host = HOST, server = sharedImages }: Target = {},
): Promise<Response> {
  return fetch(`${server}${path}`, { headers: { Host: host } });
}

/** What the stand-in returns for a path. */
function contentOf(path: string, host = HOST): string {
  return path.startsWith('/_image?') ? path : `http://${host}${path}`;
}

/** Request a path and expect the content that was rendered for it. */
async function expectPage(
  path: string,
  status: 'HIT' | 'STALE' | 'MISS',
  target: Target = {},
  content = contentOf(path, target.host),
): Promise<void> {
  const response = await request(path, target);
  const message = `${target.host ?? HOST}${path}`;
  expect(await response.text(), message).toBe(content);
  expect(response.headers.get('x-astro-cache'), message).toBe(status);
}

/** Expect that each path gets its own page, rendered first and then stored. */
async function expectSeparatePages(paths: string[]): Promise<void> {
  for (const path of paths) await expectPage(path, 'MISS');
  for (const path of paths) await expectPage(path, 'HIT');
}

/** Build and start a site in a directory of its own. */
async function startSite(
  name: string,
  imagesDependOnHost: boolean,
): Promise<string> {
  const siteDir = join(root, name);
  const adapterDir = join(siteDir, 'dist', 'server', '.astro-bun-adapter');
  await mkdir(join(siteDir, 'dist', 'client'), { recursive: true });
  await mkdir(adapterDir, { recursive: true });
  await writeFile(join(adapterDir, 'static-manifest.json'), '{}');
  await writeFile(join(adapterDir, 'build-id'), 'test');
  await bundleServer(siteDir, astroModules(imagesDependOnHost));
  return startServer(siteDir, 'production');
}

beforeAll(async () => {
  root = await mkdtemp(join(tmpdir(), 'astro-bun-cache-'));
  sharedImages = await startSite('shared-images', false);
  separateImages = await startSite('separate-images', true);
});

afterAll(async () => {
  await stopServers();
  await rm(root, { recursive: true, force: true });
});

// The tests share one cache, so each of them uses its own paths.
describe('Server', () => {
  describe('cached page', () => {
    describe('request', () => {
      test('returns the page of each host', async () => {
        // The first host must not decide what the others receive.
        const hosts = ['evil.example', HOST, `${HOST}:8080`];

        for (const status of ['MISS', 'HIT'] as const) {
          for (const host of hosts)
            await expectPage('/hosts', status, { host });
        }
      });

      test('ignores the spelling of the host', async () => {
        const content = contentOf('/spelling');

        await expectPage('/spelling', 'MISS');
        for (const host of ['Site.EXAMPLE', `${HOST}:80`]) {
          await expectPage('/spelling', 'HIT', { host }, content);
        }
      });

      test('returns the stale page of each host', async () => {
        const hosts = ['evil.example', HOST];

        for (const host of hosts) await expectPage('/stale', 'MISS', { host });
        await Bun.sleep(1100);
        for (const host of hosts) await expectPage('/stale', 'STALE', { host });

        // Whether the new page is ready or not, it belongs to the same host.
        for (const host of hosts) {
          const response = await request('/stale', { host });
          expect(await response.text()).toBe(contentOf('/stale', host));
        }
      });

      test('renders once per host for concurrent requests', async () => {
        const hosts = ['evil.example', HOST, 'evil.example', HOST];

        const responses = await Promise.all(
          hosts.map((host) => request('/slow', { host })),
        );

        const bodies = await Promise.all(responses.map((r) => r.text()));
        expect(bodies).toEqual(hosts.map((host) => contentOf('/slow', host)));
        const renders = responses.map((r) => r.headers.get('x-render'));
        expect(new Set(renders).size).toBe(2);
        expect(renders.slice(2)).toEqual(renders.slice(0, 2));
      });

      test('returns the page of each query string', async () => {
        await expectSeparatePages(['/blog', '/blog?page=1', '/blog?page=2']);
      });

      test('ignores the order of different parameters', async () => {
        await expectPage('/order?a=1&b=2', 'MISS');
        await expectPage(
          '/order?b=2&a=1',
          'HIT',
          {},
          contentOf('/order?a=1&b=2'),
        );
      });

      test('keeps the order of repeated parameters', async () => {
        await expectSeparatePages(['/tags?tag=a&tag=b', '/tags?tag=b&tag=a']);
      });

      test('separates an encoded question mark from a query', async () => {
        await expectSeparatePages([
          '/question?page=2',
          '/question%3Fpage=2',
          '/_image?href=question.png',
          '/_image%3Fhref=question.png',
        ]);
      });

      test('treats a path that only starts like the image route as a page', async () => {
        await expectSeparatePages([
          '/_images?page=1',
          '/_images?page=2',
          '/_image/a?page=1',
          '/_image/a?page=2',
        ]);
      });
    });

    describe('expire', () => {
      test('removes the path for every host and query', async () => {
        const hosts = [HOST, 'other.example'];
        const paths = ['/news', '/news?page=1'];

        for (const host of hosts) {
          for (const path of [...paths, '/news/post']) {
            await expectPage(path, 'MISS', { host });
            await expectPage(path, 'HIT', { host });
          }
        }

        expect((await request('/expire?path=/news')).status).toBe(200);

        for (const host of hosts) {
          for (const path of paths) await expectPage(path, 'MISS', { host });
          await expectPage('/news/post', 'HIT', { host });
        }
      });
    });
  });

  describe('cached image', () => {
    describe('request', () => {
      test('renders once for all hosts', async () => {
        const path = '/_image?href=shared.png';

        await expectPage(path, 'MISS', { host: 'evil.example' });
        await expectPage(path, 'HIT');
      });

      test('renders per host when the endpoint depends on it', async () => {
        const path = '/_image?href=separate.png';
        const hosts = ['evil.example', HOST];

        for (const status of ['MISS', 'HIT'] as const) {
          for (const host of hosts) {
            await expectPage(path, status, { host, server: separateImages });
          }
        }
      });

      test('ignores parameters that do not change the image', async () => {
        const path = '/_image?href=photo.png&w=100';
        await expectPage(path, 'MISS');
        await expectPage(`${path}&utm_source=mail`, 'HIT', {}, path);
        await expectPage('/_image?href=photo.png&w=200', 'MISS');
      });
    });
  });
});
