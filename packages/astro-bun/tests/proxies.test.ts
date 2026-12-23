import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { bundleServer, startServer, stopServers } from './fixture.ts';

const CONNECTION_ADDRESS = '127.0.0.1';
const NOT_FOUND_PAGE = '<h1>Page not found</h1>';
const STATIC_FILE = 'static file';
const FORWARDED = {
  'X-Forwarded-For': '192.0.2.66, 203.0.113.9, 10.0.0.1',
  'X-Forwarded-Proto': 'https',
  'X-Forwarded-Host': 'site.example',
};

type Site = {
  /** Value of the adapter option. */
  trustedProxies?: string[];
  /** Value of `security.allowedDomains` in Astro. */
  allowedDomains?: { hostname: string; protocol: string; port?: string }[];
};

const ALLOWED_DOMAINS = [{ hostname: 'site.example', protocol: 'https' }];

/** The tests connect from 127.0.0.1. */
const SITES = {
  off: {},
  listed: { trustedProxies: ['127.0.0.0/8', '10.0.0.0/8'] },
  unlisted: { trustedProxies: ['10.0.0.0/8'] },
  restricted: {
    trustedProxies: ['127.0.0.1', '10.0.0.0/8'],
    allowedDomains: ALLOWED_DOMAINS,
  },
  restrictedUnlisted: {
    trustedProxies: ['10.0.0.0/8'],
    allowedDomains: ALLOWED_DOMAINS,
  },
  restrictedOnly: {
    allowedDomains: [
      { hostname: 'site.example', protocol: 'https' },
      { hostname: 'site.example', protocol: 'http' },
      { hostname: 'site.example', protocol: 'https', port: '8443' },
      { hostname: 'other.example', protocol: 'https' },
    ],
  },
} satisfies Record<string, Site>;

type SiteName = keyof typeof SITES;

let root: string;
const origins = {} as Record<SiteName, string>;

/**
 * Modules that exist only inside an Astro build. The app is the real one from
 * Astro, with endpoints that return what the site sees of a request.
 */
function astroModules({ trustedProxies, allowedDomains }: Site) {
  const astroApp = fileURLToPath(import.meta.resolve('astro/app'));
  return {
    'virtual:@scale.digital/astro-bun/config': `
      export default ${JSON.stringify({
        cache: {
          maxByteSize: 1024 * 1024,
          maxDiskByteSize: 1024 * 1024,
          warmOnInit: false,
        },
        imageEndpointRoute: '/_image',
        imagesDependOnHost: false,
        staticCacheControl: 'public, max-age=60',
        host: '127.0.0.1',
        port: 0,
        trustedProxies,
      })};
    `,
    'astro/env/setup': 'export function setGetEnv() {}',
    'astro/app/entrypoint': `
      import { App } from ${JSON.stringify(astroApp)};

      async function describeRequest({ url, clientAddress, request }, headers) {
        const body = await request.text();
        return Response.json({ url: url.href, clientAddress, body }, { headers });
      }

      const endpoints = {
        '/request': {
          GET: (context) => describeRequest(context),
          POST: (context) => describeRequest(context),
        },
        '/cached': {
          GET: (context) =>
            describeRequest(context, { 'Cache-Control': 's-maxage=60' }),
        },
      };

      function createRoute(route, type, prerender) {
        return {
          routeData: {
            route,
            component: route,
            pathname: route,
            pattern: new RegExp('^' + route + '/?$'),
            segments: [[{ content: route.slice(1), dynamic: false, spread: false }]],
            params: [],
            type,
            prerender,
            isIndex: false,
            fallbackRoutes: [],
            distURL: [],
            origin: 'project',
          },
          file: '', links: [], scripts: [], styles: [],
        };
      }

      export const createApp = () => new App({
        adapterName: 'test',
        base: '/',
        trailingSlash: 'ignore',
        buildFormat: 'directory',
        serverLike: true,
        checkOrigin: true,
        // Astro checks the origin only if there is a middleware, as in a build.
        middleware: async () => ({}),
        allowedDomains: ${JSON.stringify(allowedDomains)},
        // Rejected requests must not fill the test output.
        logger: () => ({ default: { write() {} } }),
        routes: [
          ...Object.keys(endpoints).map((route) =>
            createRoute(route, 'endpoint', false)),
          createRoute('/404', 'page', true),
        ],
        renderers: [],
        assets: new Set(),
        clientDirectives: new Map(),
        componentMetadata: new Map(),
        entryModules: {},
        inlinedScripts: new Map(),
        pageMap: new Map(Object.entries(endpoints).map(([route, endpoint]) => [
          route,
          async () => ({ page: async () => endpoint }),
        ])),
      });
    `,
  };
}

async function writeSite(name: SiteName): Promise<void> {
  const clientDir = join(root, name, 'dist', 'client');
  const adapterDir = join(root, name, 'dist', 'server', '.astro-bun-adapter');
  await mkdir(clientDir, { recursive: true });
  await mkdir(adapterDir, { recursive: true });

  await writeFile(join(clientDir, '404.html'), NOT_FOUND_PAGE);
  await writeFile(join(clientDir, 'file.txt'), STATIC_FILE);
  const manifest = {
    '/file.txt': {
      filePath: 'file.txt',
      headers: { 'Content-Type': 'text/plain', ETag: '"file"' },
    },
  };
  await writeFile(
    join(adapterDir, 'static-manifest.json'),
    JSON.stringify(manifest),
  );
  await writeFile(join(adapterDir, 'build-id'), 'test');
}

function request(
  site: SiteName,
  path: string,
  headers: Record<string, string> = {},
): Promise<Response> {
  return fetch(`${origins[site]}${path}`, { headers });
}

/** Expect a cached page that was rendered for `url`. */
async function expectCachedPage(
  site: SiteName,
  headers: Record<string, string>,
  status: 'HIT' | 'MISS',
  url: string,
): Promise<void> {
  const response = await request(site, '/cached', headers);
  const message = `${site} ${JSON.stringify(headers)}`;
  expect(await response.json(), message).toMatchObject({ url });
  expect(response.headers.get('x-astro-cache'), message).toBe(status);
}

/** Submit a form as a browser does from a page of `origin`. */
function submitForm(
  site: SiteName,
  origin: string,
  headers: Record<string, string> = {},
): Promise<Response> {
  return fetch(`${origins[site]}/request`, {
    method: 'POST',
    body: 'name=value',
    headers: {
      ...headers,
      'Content-Type': 'application/x-www-form-urlencoded',
      Origin: origin,
    },
  });
}

/** What the site sees if no forwarded value counts. */
function connectionOf(site: SiteName) {
  return {
    url: `${origins[site]}/request`,
    clientAddress: CONNECTION_ADDRESS,
    body: '',
  };
}

beforeAll(async () => {
  root = await mkdtemp(join(tmpdir(), 'astro-bun-proxies-'));
  for (const [name, site] of Object.entries(SITES) as [SiteName, Site][]) {
    await writeSite(name);
    await bundleServer(join(root, name), astroModules(site));
    origins[name] = await startServer(join(root, name), 'production');
  }
});

afterAll(async () => {
  await stopServers();
  await rm(root, { recursive: true, force: true });
});

describe('Server', () => {
  describe('listed proxy', () => {
    describe('forward', () => {
      test('returns the forwarded address, host and protocol', async () => {
        for (const site of ['listed', 'restricted'] as const) {
          const response = await request(site, '/request', FORWARDED);

          expect(await response.json(), site).toEqual({
            url: 'https://site.example/request',
            clientAddress: '203.0.113.9',
            body: '',
          });
        }
      });

      test('ignores invalid, empty and missing values', async () => {
        const cases: Record<string, string>[] = [
          {
            'X-Forwarded-For': '203.0.113.9, junk',
            'X-Forwarded-Proto': 'ftp',
            'X-Forwarded-Host': 'user@site.example',
          },
          {
            'X-Forwarded-For': '',
            'X-Forwarded-Proto': '',
            'X-Forwarded-Host': '',
          },
          {},
        ];

        for (const headers of cases) {
          const response = await request('listed', '/request', headers);

          expect(await response.json(), JSON.stringify(headers)).toEqual(
            connectionOf('listed'),
          );
        }
      });

      test('ignores a host outside the allowed domains', async () => {
        const response = await request('restricted', '/request', {
          ...FORWARDED,
          'X-Forwarded-Host': 'evil.example',
        });

        expect(await response.json()).toEqual({
          ...connectionOf('restricted'),
          clientAddress: '203.0.113.9',
        });
      });

      test('ignores a forged first value of an allowed host', async () => {
        const response = await request('restricted', '/request', {
          ...FORWARDED,
          'X-Forwarded-Host': 'site.example, evil.example',
        });

        expect(await response.json()).toEqual({
          ...connectionOf('restricted'),
          clientAddress: '203.0.113.9',
        });
      });
    });
  });

  describe('unlisted proxy', () => {
    describe('forward', () => {
      test('keeps the address, host and protocol of the connection', async () => {
        for (const site of ['off', 'unlisted', 'restrictedUnlisted'] as const) {
          const response = await request(site, '/request', FORWARDED);

          expect(await response.json(), site).toEqual(connectionOf(site));
        }
      });
    });
  });

  describe('form', () => {
    describe('submit', () => {
      test('accepts the forwarded origin and keeps the body', async () => {
        for (const site of ['listed', 'restricted'] as const) {
          const response = await submitForm(
            site,
            'https://site.example',
            FORWARDED,
          );

          expect(response.status, site).toBe(200);
          expect(await response.json(), site).toEqual({
            url: 'https://site.example/request',
            clientAddress: '203.0.113.9',
            body: 'name=value',
          });
        }
      });

      test('rejects a foreign origin', async () => {
        for (const site of ['listed', 'restricted'] as const) {
          const response = await submitForm(
            site,
            'https://evil.example',
            FORWARDED,
          );

          expect(response.status, site).toBe(403);
        }
      });

      test('rejects the forwarded origin without a listed proxy', async () => {
        for (const site of ['off', 'unlisted', 'restrictedUnlisted'] as const) {
          const response = await submitForm(
            site,
            'https://site.example',
            FORWARDED,
          );

          expect(response.status, site).toBe(403);
        }
      });
    });
  });

  describe('cached page through proxy', () => {
    describe('request', () => {
      test('separates protocol and host of a listed proxy', async () => {
        const origins = [
          'https://a.example',
          'http://a.example',
          'https://b.example',
          'https://a.example:8443',
        ];

        for (const status of ['MISS', 'HIT'] as const) {
          for (const origin of origins) {
            const { protocol, host } = new URL(origin);
            const headers = {
              'X-Forwarded-Proto': protocol.slice(0, -1),
              'X-Forwarded-Host': host,
            };
            await expectCachedPage(
              'listed',
              headers,
              status,
              `${origin}/cached`,
            );
          }
        }
      });

      test('ignores rejected values', async () => {
        for (const site of ['off', 'unlisted', 'restrictedUnlisted'] as const) {
          const url = `${origins[site]}/cached`;

          await expectCachedPage(site, FORWARDED, 'MISS', url);
          await expectCachedPage(site, {}, 'HIT', url);
        }
      });

      test('separates values that Astro applies itself', async () => {
        const https = {
          'X-Forwarded-Proto': 'https',
          'X-Forwarded-Host': 'site.example',
        };
        const cases: [Record<string, string>, string][] = [
          [https, 'https://site.example'],
          [{ ...https, 'X-Forwarded-Proto': 'http' }, 'http://site.example'],
          [
            { ...https, 'X-Forwarded-Host': 'other.example' },
            'https://other.example',
          ],
          [
            { ...https, 'X-Forwarded-Port': '8443' },
            'https://site.example:8443',
          ],
          [{}, origins.restrictedOnly],
        ];

        for (const status of ['MISS', 'HIT'] as const) {
          for (const [headers, origin] of cases) {
            await expectCachedPage(
              'restrictedOnly',
              headers,
              status,
              `${origin}/cached`,
            );
          }
        }
      });
    });
  });

  describe('other content through proxy', () => {
    describe('request', () => {
      test('serves static files, cached pages and error pages', async () => {
        const file = await request('listed', '/file.txt', FORWARDED);
        expect(file.headers.get('x-astro-cache')).toBe('STATIC');
        expect(await file.text()).toBe(STATIC_FILE);

        for (const status of ['MISS', 'HIT']) {
          const page = await request('listed', '/cached', FORWARDED);
          expect(page.headers.get('x-astro-cache')).toBe(status);
          expect(await page.json(), status).toMatchObject({
            url: 'https://site.example/cached',
          });
        }

        const unknown = await request('listed', '/unknown', FORWARDED);
        expect(unknown.status).toBe(404);
        expect(await unknown.text()).toBe(NOT_FOUND_PAGE);
      });
    });
  });
});
