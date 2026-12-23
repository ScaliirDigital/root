import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { mkdir, mkdtemp, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { bundleServer, startServer, stopServers } from './fixture.ts';

const STATIC_CACHE_CONTROL = 'public, max-age=60';
const PAGE_CACHE_CONTROL = 'public, s-maxage=30';
const POLICY = "default-src 'self'";
const NETWORK_BODY = 'Fetched over the network';
const PAGES = { 404: '<h1>Page not found</h1>', 500: '<h1>Server error</h1>' };

type Site = {
  /** How the site provides its error pages. */
  errorPages: 'prerendered' | 'on demand' | 'none';
  /** Error page files, by path in the client directory. */
  files: Record<string, string>;
  cache?: boolean;
  base?: string;
  /** Locale with its own prerendered 404 page. */
  locale?: string;
  /** Value of the adapter option. */
  staticCacheControl?: string;
};

const SITES = {
  file: {
    errorPages: 'prerendered',
    files: { '404.html': PAGES[404], '500.html': PAGES[500] },
  },
  directory: {
    errorPages: 'prerendered',
    files: { '404/index.html': PAGES[404], '500/index.html': PAGES[500] },
  },
  cached: {
    errorPages: 'prerendered',
    files: { '404.html': PAGES[404], '500.html': PAGES[500] },
    cache: true,
  },
  based: {
    errorPages: 'prerendered',
    files: { '404.html': PAGES[404], '500.html': PAGES[500] },
    base: '/docs',
  },
  localized: {
    errorPages: 'prerendered',
    files: {
      '404.html': 'Default 404 page',
      'de/404/index.html': PAGES[404],
      'de/404.html': 'Public file',
    },
    locale: 'de',
  },
  padded: {
    errorPages: 'prerendered',
    files: { '404.html': PAGES[404] },
    staticCacheControl: `${STATIC_CACHE_CONTROL} `,
  },
  linked: { errorPages: 'prerendered', files: {} },
  onDemand: { errorPages: 'on demand', files: {}, cache: true },
  none: { errorPages: 'none', files: {} },
} satisfies Record<string, Site>;

type SiteName = keyof typeof SITES;

let root: string;
const origins = {} as Record<SiteName, string>;

/**
 * Modules that exist only inside an Astro build. The app is the real one from
 * Astro, with a manifest that holds only what these requests need.
 */
function astroModules({
  errorPages,
  cache = false,
  base = '/',
  locale,
  staticCacheControl = STATIC_CACHE_CONTROL,
}: Site) {
  const astroApp = fileURLToPath(import.meta.resolve('astro/app'));
  return {
    'virtual:@scale.digital/astro-bun/config': `
      export default ${JSON.stringify({
        cache: cache && {
          maxByteSize: 1024 * 1024,
          maxDiskByteSize: 1024 * 1024,
          warmOnInit: false,
        },
        imageEndpointRoute: '/_image',
        staticCacheControl,
        base: base === '/' ? '' : base,
        trailingSlash: 'ignore',
        host: '127.0.0.1',
        port: 0,
      })};
    `,
    'astro/env/setup': 'export function setGetEnv() {}',
    'astro/app/entrypoint': `
      import { App } from ${JSON.stringify(astroApp)};

      globalThis.fetch = async () => new Response('${NETWORK_BODY}');

      const pageHeaders = { 'Cache-Control': 's-maxage=60', 'X-Route': 'yes' };
      const pages = {
        '/empty': () => new Response(null, { status: 404, headers: pageHeaders }),
        '/failing': () => { throw new Error('Expected failure in a test'); },
        '/cacheable': () => new Response('cacheable', { headers: pageHeaders }),
      };
      const errorPages = {
        '/404': () => new Response('on demand 404', { status: 404, headers: pageHeaders }),
        '/500': () => new Response('on demand 500', { status: 500 }),
      };

      function createRoute(route, prerender) {
        const names = route.slice(1).split('/');
        return {
          routeData: {
            route,
            component: route,
            pathname: route,
            pattern: new RegExp('^' + route + '/?$'),
            segments: names.map((content) => [{ content, dynamic: false, spread: false }]),
            params: [],
            type: 'page',
            prerender,
            isIndex: false,
            fallbackRoutes: [],
            distURL: [],
            origin: 'project',
          },
          file: '', links: [], scripts: [], styles: [],
        };
      }

      const kind = ${JSON.stringify(errorPages)};
      const rendered = kind === 'on demand' ? { ...pages, ...errorPages } : pages;
      const routes = Object.keys(rendered).map((route) => createRoute(route, false));
      if (kind === 'prerendered') {
        for (const route of Object.keys(errorPages)) routes.push(createRoute(route, true));
      }
      const locale = ${JSON.stringify(locale)};
      if (locale) routes.push(createRoute('/' + locale + '/404', true));

      export const createApp = () => new App({
        adapterName: 'test',
        base: ${JSON.stringify(base)},
        trailingSlash: 'ignore',
        buildFormat: 'directory',
        i18n: locale && {
          strategy: 'manual',
          defaultLocale: 'en',
          locales: ['en', locale],
          domainLookupTable: {},
        },
        serverLike: true,
        // Expected failures must not fill the test output.
        logger: () => ({ default: { write() {} } }),
        routes,
        renderers: [],
        assets: new Set(),
        clientDirectives: new Map(),
        componentMetadata: new Map(),
        entryModules: {},
        inlinedScripts: new Map(),
        pageMap: new Map(Object.entries(rendered).map(([route, render]) => [
          route,
          async () => ({
            page: async () => ({
              default: Object.assign(render, { isAstroComponentFactory: true }),
            }),
          }),
        ])),
      });
    `,
  };
}

async function writeSite(name: SiteName, site: Site): Promise<void> {
  const clientDir = join(root, name, 'dist', 'client');
  const adapterDir = join(root, name, 'dist', 'server', '.astro-bun-adapter');
  await mkdir(clientDir, { recursive: true });
  await mkdir(adapterDir, { recursive: true });

  const manifest: Record<string, object> = {};
  for (const [filePath, content] of Object.entries(site.files)) {
    await mkdir(dirname(join(clientDir, filePath)), { recursive: true });
    await writeFile(join(clientDir, filePath), content);
    manifest[`/${filePath}`] = {
      filePath,
      type: 'errorPage',
      headers: {
        // The 500 page has its own value, as Astro middleware can set it.
        'cache-control': filePath.startsWith('500')
          ? PAGE_CACHE_CONTROL
          : STATIC_CACHE_CONTROL,
        'content-length': String(content.length),
        'content-security-policy': POLICY,
        'content-type': 'text/html',
        ETag: '"error-page"',
      },
    };
  }
  await writeFile(
    join(adapterDir, 'static-manifest.json'),
    JSON.stringify(manifest),
  );
  await writeFile(join(adapterDir, 'build-id'), 'test');
}

function request(
  site: SiteName,
  path: string,
  { method = 'GET', headers = {} as Record<string, string> } = {},
): Promise<Response> {
  return fetch(`${origins[site]}${path}`, { method, headers });
}

async function expectErrorPage(
  response: Response,
  status: 404 | 500,
  label: string,
): Promise<void> {
  expect(response.status, label).toBe(status);
  expect(response.headers.get('Content-Type'), label).toBe('text/html');
  expect(await response.text(), label).toBe(PAGES[status]);
}

beforeAll(async () => {
  root = await mkdtemp(join(tmpdir(), 'astro-bun-errors-'));
  for (const [name, site] of Object.entries(SITES) as [SiteName, Site][]) {
    await writeSite(name, site);
    await bundleServer(join(root, name), astroModules(site));
  }
  await writeFile(join(root, 'secret.html'), 'secret');
  await symlink(
    join(root, 'secret.html'),
    join(root, 'linked', 'dist', 'client', '404.html'),
  );
  for (const name of Object.keys(SITES) as SiteName[]) {
    origins[name] = await startServer(join(root, name), 'production');
  }
});

afterAll(async () => {
  await stopServers();
  await rm(root, { recursive: true, force: true });
});

describe('Server', () => {
  describe('unknown path', () => {
    describe('request', () => {
      test('returns the prerendered 404 page in both output forms', async () => {
        for (const site of ['file', 'directory'] as const) {
          await expectErrorPage(await request(site, '/unknown'), 404, site);
        }
      });

      test('keeps the headers from Astro without the static cache headers', async () => {
        const response = await request('file', '/unknown');

        expect(response.headers.get('Content-Security-Policy')).toBe(POLICY);
        expect(response.headers.get('ETag')).toBeNull();
        expect(response.headers.get('Cache-Control')).toBeNull();
      });

      test('finds the page of a site with a base path', async () => {
        const response = await request('based', '/docs/unknown');

        await expectErrorPage(response, 404, 'based');
      });

      test('prefers the output form that Astro asks for', async () => {
        const response = await request('localized', '/de/unknown');

        await expectErrorPage(response, 404, 'localized');
      });

      test('drops the static cache header when the option has extra spaces', async () => {
        const response = await request('padded', '/unknown');

        expect(response.headers.get('Cache-Control')).toBeNull();
        await expectErrorPage(response, 404, 'padded');
      });

      test('returns no body when the page links outside', async () => {
        const response = await request('linked', '/unknown');

        expect(response.status).toBe(404);
        expect(await response.text()).toBe('');
      });

      test('keeps the default page of Astro when the site has none', async () => {
        const response = await request('none', '/unknown');

        expect(response.status).toBe(404);
        expect(await response.text()).toContain('404: Not Found');
      });

      test('renders an error page on demand', async () => {
        const response = await request('onDemand', '/unknown');

        expect(response.status).toBe(404);
        expect(await response.text()).toBe('on demand 404');
      });

      test('ignores a forged host', async () => {
        const requests = [
          { site: 'file', method: 'GET', path: '/unknown' },
          { site: 'file', method: 'POST', path: '/404.html' },
          { site: 'based', method: 'GET', path: '/docs/404.html' },
        ] as const;

        for (const host of ['attacker.example', 'localhost']) {
          for (const { site, method, path } of requests) {
            const response = await request(site, path, {
              method,
              headers: { Host: host },
            });

            await expectErrorPage(response, 404, `${host} ${method} ${path}`);
          }
        }
      });
    });
  });

  describe('failing page', () => {
    describe('request', () => {
      test('returns the prerendered 500 page in both output forms', async () => {
        for (const site of ['file', 'directory'] as const) {
          await expectErrorPage(await request(site, '/failing'), 500, site);
        }
      });

      test('keeps a cache header that Astro generated for the page', async () => {
        const response = await request('file', '/failing');

        expect(response.headers.get('Cache-Control')).toBe(PAGE_CACHE_CONTROL);
      });
    });
  });

  describe('empty page', () => {
    describe('request', () => {
      test('returns the prerendered 404 page with the headers of the route', async () => {
        for (const site of ['file', 'directory'] as const) {
          const response = await request(site, '/empty');

          expect(response.headers.get('X-Route'), site).toBe('yes');
          await expectErrorPage(response, 404, site);
        }
      });
    });
  });

  describe('error page header', () => {
    describe('request', () => {
      test('returns the status and headers without a body', async () => {
        for (const site of ['file', 'cached'] as const) {
          for (const path of ['/unknown', '/empty', '/failing']) {
            const label = `${site} ${path}`;
            const get = await request(site, path);
            const head = await request(site, path, { method: 'HEAD' });
            get.headers.delete('Date');
            head.headers.delete('Date');

            expect(head.status, label).toBe(get.status);
            expect(Object.fromEntries(head.headers), label).toEqual(
              Object.fromEntries(get.headers),
            );
            expect(await get.text(), label).not.toBe('');
            expect(await head.text(), label).toBe('');
          }
        }
      });
    });
  });

  describe('error page', () => {
    describe('store', () => {
      test('never stores a prerendered error page', async () => {
        const paths = [
          ['/unknown', 404],
          ['/empty', 404],
          ['/failing', 500],
        ] as const;

        for (const [path, status] of paths) {
          for (const attempt of ['first', 'second']) {
            const label = `${attempt} ${path}`;
            const response = await request('cached', path);

            expect(response.headers.get('x-astro-cache'), label).toBe('BYPASS');
            await expectErrorPage(response, status, label);
          }
        }
      });

      test('still stores other responses', async () => {
        const requests = [
          ['cached', '/cacheable'],
          ['onDemand', '/unknown'],
        ] as const;

        for (const [site, path] of requests) {
          // The entry is stored once the first body has arrived.
          const body = await (await request(site, path)).text();
          const second = await request(site, path);

          expect(second.headers.get('x-astro-cache'), site).toBe('HIT');
          expect(await second.text(), site).toBe(body);
        }
      });
    });
  });
});
