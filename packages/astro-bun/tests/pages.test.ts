import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { mkdir, mkdtemp, rm, symlink, writeFile } from 'node:fs/promises';
import { connect } from 'node:net';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { brotliDecompressSync, gunzipSync } from 'node:zlib';
import { mergeConfig } from 'astro/config';
import bun from '../src/index.ts';
import { bundleServer, startServer, stopServers } from './fixture.ts';

const POLICY = "default-src 'self'";
const CONFIG_MODULE = 'virtual:@scale.digital/astro-bun/config';
const SECRET = 'outside the client directory';
const NOT_FOUND = '<h1>Page not found</h1>';
const ON_DEMAND = 'Rendered on demand';
const STYLES = 'h1 { color: red }';
const ROBOTS = 'User-agent: *';
const ENDPOINT = 'Prerendered endpoint';
const REPORT = '<h1>Report from an endpoint</h1>';
const PUBLIC_HTML = '<h1>Public file</h1>';
const DEMO = '<h1>Public folder</h1>';

const TRAILING_SLASHES = ['ignore', 'always', 'never'] as const;
const FORMATS = ['directory', 'file', 'preserve'] as const;
const BASES = ['/', '/docs', '/docs/'] as const;

/** Content of each page, by route. `/blog` is an index page. */
const PAGES = {
  '/': '<h1>Home</h1>',
  '/about': '<h1>About</h1>',
  '/blog': '<h1>Blog</h1>',
  '/blog/post': '<h1>Post</h1>',
  '/v1.0': '<h1>Version</h1>',
  '/products/500': '<h1>Product 500</h1>',
  '/tags/index': '<h1>Tag index</h1>',
  '/größe': '<h1>Größe</h1>',
};

/** Pages from `getStaticPaths`. */
const DYNAMIC_ROUTES = ['/blog/post', '/tags/index'];
const ENDPOINTS = ['/data', '/report.v1-beta', '/report.html'];

type BuildHook = 'astro:build:generated' | 'astro:build:done';

type Site = {
  label: string;
  trailingSlash: (typeof TRAILING_SLASHES)[number];
  format: (typeof FORMATS)[number];
  base: (typeof BASES)[number];
  /** The base without a trailing slash. */
  prefix: string;
  /** The part before the paths of the site, with and without the base. */
  prefixes: string[];
};

const SITES: Site[] = TRAILING_SLASHES.flatMap((trailingSlash) =>
  FORMATS.flatMap((format) =>
    BASES.map((base) => {
      const prefix = base.replace(/\/$/, '');
      return {
        label: `${trailingSlash} ${format} ${base}`,
        trailingSlash,
        format,
        base,
        prefix,
        prefixes: prefix ? ['', prefix] : [''],
      };
    }),
  ),
);

let root: string;
const origins = new Map<Site, string>();

/** The file that Astro writes for a page. */
function pageFile(route: string, format: Site['format']): string {
  if (route === '/') return 'index.html';
  const isFile =
    route === '/404' ||
    format === 'file' ||
    (format === 'preserve' && route !== '/blog');
  return `${route.slice(1)}${isFile ? '.html' : '/index.html'}`;
}

/** The real app from Astro, with an on-demand page and a prerendered 404 page. */
function appModule({ base, trailingSlash, format }: Site): string {
  const astroApp = fileURLToPath(import.meta.resolve('astro/app'));
  return `
    import { App } from ${JSON.stringify(astroApp)};

    const createRoute = (route, prerender) => ({
      routeData: {
        route,
        component: route,
        pathname: route,
        pattern: new RegExp('^' + route + '/?$'),
        segments: [[{ content: route.slice(1), dynamic: false, spread: false }]],
        params: [],
        type: 'page',
        prerender,
        isIndex: false,
        fallbackRoutes: [],
        distURL: [],
        origin: 'project',
      },
      file: '', links: [], scripts: [], styles: [],
    });
    const render = () => new Response('${ON_DEMAND}');

    export const createApp = () => new App({
      adapterName: 'test',
      base: ${JSON.stringify(base)},
      trailingSlash: ${JSON.stringify(trailingSlash)},
      buildFormat: ${JSON.stringify(format)},
      serverLike: true,
      logger: () => ({ default: { write() {} } }),
      routes: [createRoute('/live', false), createRoute('/404', true)],
      renderers: [],
      assets: new Set(),
      clientDirectives: new Map(),
      componentMetadata: new Map(),
      entryModules: {},
      inlinedScripts: new Map(),
      pageMap: new Map([['/live', async () => ({
        page: async () => ({
          default: Object.assign(render, { isAstroComponentFactory: true }),
        }),
      })]]),
    });
  `;
}

/** Run the adapter on the files of a site and return its server options. */
async function runAdapter(siteRoot: string, site: Site): Promise<string> {
  const outDir = pathToFileURL(join(siteRoot, 'dist/'));
  let config: Record<string, unknown> = {
    outDir,
    base: site.base,
    trailingSlash: site.trailingSlash,
    build: {
      client: new URL('client/', outDir),
      server: new URL('server/', outDir),
      assets: '_astro',
      format: site.format,
    },
    image: { endpoint: { route: '/_image' } },
    server: { host: '127.0.0.1', port: 0 },
    vite: {},
  };
  const headers = new Headers({ 'Content-Security-Policy': POLICY });
  // Astro ends the paths of dynamic routes with a slash for `always`.
  const slash = site.trailingSlash === 'always' ? '/' : '';
  const routeToHeaders = new Map<string, object>();
  for (const path of ENDPOINTS) {
    routeToHeaders.set(path, {
      headers: new Headers(),
      route: { type: 'endpoint' },
    });
  }
  for (const route of [...Object.keys(PAGES), '/404']) {
    const path = DYNAMIC_ROUTES.includes(route) ? `${route}${slash}` : route;
    const name = route === '/' || route === '/blog' ? `${route}/index` : route;
    const entrypoint = join('src/pages', `${name}.astro`);
    routeToHeaders.set(path, {
      headers,
      route: { type: 'page', entrypoint, origin: 'project' },
    });
  }

  const hooks = bun().hooks as Record<
    'astro:config:setup' | 'astro:config:done' | BuildHook,
    (options: object) => unknown
  >;
  await hooks['astro:config:setup']({
    command: 'build',
    config,
    updateConfig(changes: object) {
      config = mergeConfig(config, changes);
    },
  });
  await hooks['astro:config:done']({ config, setAdapter() {} });
  await hooks['astro:build:generated']({ routeToHeaders });
  await hooks['astro:build:done']({ logger: { info() {} } });

  const { plugins } = config.vite as {
    plugins: { load: (id: string) => string }[];
  };
  return plugins[0]?.load(`\0${CONFIG_MODULE}`) ?? '';
}

async function createSite(site: Site, index: number): Promise<void> {
  const siteRoot = join(root, String(index));
  const clientDir = join(siteRoot, 'dist', 'client');
  const files: Record<string, string> = {
    '404.html': NOT_FOUND,
    '_astro/app.css': STYLES,
    'robots.txt': ROBOTS,
    data: ENDPOINT,
    'report.v1-beta': ENDPOINT,
    'report.html': REPORT,
    'public.html': PUBLIC_HTML,
    'demo/index.html': DEMO,
  };
  for (const [route, content] of Object.entries(PAGES)) {
    files[pageFile(route, site.format)] = content;
  }
  for (const [filePath, content] of Object.entries(files)) {
    await mkdir(dirname(join(clientDir, filePath)), { recursive: true });
    await writeFile(join(clientDir, filePath), content);
  }
  await symlink(join(root, 'secret.txt'), join(clientDir, 'link.txt'));

  await bundleServer(siteRoot, {
    [CONFIG_MODULE]: await runAdapter(siteRoot, site),
    'astro/env/setup': 'export function setGetEnv() {}',
    'astro/app/entrypoint': appModule(site),
  });
  origins.set(site, await startServer(siteRoot, 'production'));
}

/** Send a request without following redirects or decompressing the body. */
function request(
  site: Site,
  path: string,
  { method = 'GET', headers = {} as Record<string, string> } = {},
): Promise<Response> {
  return fetch(`${origins.get(site)}${path}`, {
    method,
    headers: { 'Accept-Encoding': 'identity', ...headers },
    redirect: 'manual',
    decompress: false,
  });
}

/** Read the status and target of a path that `fetch` would change. */
async function requestRaw(site: Site, path: string): Promise<string> {
  const { hostname, port } = new URL(origins.get(site) ?? '');
  const { promise, resolve, reject } = Promise.withResolvers<string>();
  let response = '';
  const socket = connect(Number(port), hostname, () => {
    socket.write(
      `GET ${path} HTTP/1.1\r\nHost: site.example\r\nConnection: close\r\n\r\n`,
    );
  });
  socket.on('data', (data) => {
    response += data;
  });
  socket.on('close', () => resolve(response));
  socket.on('error', reject);
  return promise;
}

/** Whether Astro prefers URLs that end like this one. */
function isPreferred({ trailingSlash }: Site, slash: string): boolean {
  return (
    trailingSlash === 'ignore' ||
    (trailingSlash === 'always') === (slash === '/')
  );
}

/** All URLs of the pages, with the target of those that redirect. */
function pageUrls(site: Site) {
  return Object.entries(PAGES)
    .flatMap(([route, content]) =>
      site.prefixes.flatMap((prefix) =>
        ['', '/'].map((slash) => {
          // The home page is the prefix itself, with and without a slash.
          const path = route === '/' ? '' : encodeURI(route);
          const url = `${prefix}${path}${slash}`;
          return {
            url,
            label: `${site.label}: ${url}`,
            content,
            target:
              url === '/' || isPreferred(site, slash)
                ? undefined
                : `${site.prefix}${path}${slash ? '' : '/'}`,
          };
        }),
      ),
    )
    .filter(({ url }) => url !== '');
}

async function expectPage(
  response: Response,
  content: string,
  label: string,
): Promise<void> {
  expect(response.status, label).toBe(200);
  expect(response.headers.get('x-astro-cache'), label).toBe('STATIC');
  expect(response.headers.get('Content-Security-Policy'), label).toBe(POLICY);
  expect(await response.text(), label).toBe(content);
}

async function expectNotFound(
  site: Site,
  path: string,
  label = `${site.label}: ${path}`,
): Promise<void> {
  const response = await request(site, path);
  expect(response.status, label).toBe(404);
  expect(await response.text(), label).toBe(NOT_FOUND);
}

beforeAll(async () => {
  root = await mkdtemp(join(tmpdir(), 'astro-bun-pages-'));
  await writeFile(join(root, 'secret.txt'), SECRET);
  await Promise.all(SITES.map(createSite));
}, 60_000);

afterAll(async () => {
  await stopServers();
  await rm(root, { recursive: true, force: true });
});

describe('Server', () => {
  describe('home page', () => {
    describe('request', () => {
      test('returns the page at the root', async () => {
        for (const site of SITES) {
          await expectPage(await request(site, '/'), PAGES['/'], site.label);
        }
      });

      test('follows the trailing slash setting at the base', async () => {
        for (const site of SITES.filter(({ prefix }) => prefix)) {
          const targets = {
            ignore: {},
            always: { '/docs': '/docs/' },
            never: { '/docs/': '/docs' },
          }[site.trailingSlash] as Record<string, string>;

          for (const path of ['/docs', '/docs/']) {
            const label = `${site.label}: ${path}`;
            const response = await request(site, path);
            const target = targets[path];

            if (target) {
              expect(response.status, label).toBe(301);
              expect(response.headers.get('Location'), label).toBe(target);
            } else {
              await expectPage(response, PAGES['/'], label);
            }
          }
        }
      });
    });
  });

  describe('page', () => {
    describe('request', () => {
      test('returns the page or redirects to its preferred URL', async () => {
        for (const site of SITES) {
          for (const { url, label, content, target } of pageUrls(site)) {
            const response = await request(site, url);

            if (target) {
              expect(response.status, label).toBe(301);
              expect(response.headers.get('Location'), label).toBe(target);
            } else {
              await expectPage(response, content, label);
            }
          }
        }
      });

      test('keeps the query and limits the lifetime of a redirect', async () => {
        const query = '?a=1&b=%2F&c=//evil.example';
        for (const site of SITES) {
          for (const { url, label, target } of pageUrls(site)) {
            if (!target) continue;
            for (const method of ['GET', 'HEAD']) {
              const response = await request(site, `${url}${query}`, {
                method,
              });

              expect(response.status, label).toBe(301);
              expect(response.headers.get('Location'), label).toBe(
                `${target}${query}`,
              );
              expect(response.headers.get('Cache-Control'), label).toBe(
                'public, max-age=86400, must-revalidate',
              );
            }
          }
        }
      });

      test('supports headers, revalidation and compression', async () => {
        const decompressors = { br: brotliDecompressSync, gzip: gunzipSync };
        for (const site of SITES) {
          for (const { url, label, content, target } of pageUrls(site)) {
            if (target) continue;
            const head = await request(site, url, { method: 'HEAD' });
            await expectPage(head, '', label);

            const tag = head.headers.get('ETag') ?? '';
            const revalidation = await request(site, url, {
              headers: { 'If-None-Match': tag },
            });
            expect(revalidation.status, label).toBe(304);
            expect(
              revalidation.headers.get('Content-Security-Policy'),
              label,
            ).toBe(POLICY);

            for (const [encoding, decompress] of Object.entries(
              decompressors,
            )) {
              const response = await request(site, url, {
                headers: { 'Accept-Encoding': encoding },
              });
              expect(response.headers.get('Content-Encoding'), label).toBe(
                encoding,
              );
              expect(
                decompress(await response.arrayBuffer()).toString(),
                label,
              ).toBe(content);
            }
          }
        }
      });

      test('never redirects to another host', async () => {
        const paths = [
          '//evil.example',
          '//evil.example/',
          '//about/',
          '//about',
          '//demo',
        ];
        for (const site of SITES) {
          for (const path of site.prefixes.flatMap((prefix) =>
            paths.map((path) => `${prefix}${path}`),
          )) {
            const response = await requestRaw(site, path);
            const target = response.match(/^location: (.*)\r$/im)?.[1] ?? '/';

            expect(
              new URL(target, 'http://site.example').host,
              `${site.label}: ${path}`,
            ).toBe('site.example');
          }
        }
      });
    });
  });

  describe('file', () => {
    describe('request', () => {
      test('returns the file below the base and without it', async () => {
        const files = [
          ['/_astro/app.css', STYLES, 'public, max-age=31536000, immutable'],
          ['/robots.txt', ROBOTS, 'public, max-age=86400, must-revalidate'],
          ['/data', ENDPOINT, 'public, max-age=86400, must-revalidate'],
          ['/report.html', REPORT, 'public, max-age=86400, must-revalidate'],
          ['/report', REPORT, 'public, max-age=86400, must-revalidate'],
          [
            '/public.html',
            PUBLIC_HTML,
            'public, max-age=86400, must-revalidate',
          ],
          ['/public', PUBLIC_HTML, 'public, max-age=86400, must-revalidate'],
          ['/demo/', DEMO, 'public, max-age=86400, must-revalidate'],
          ['/demo/index.html', DEMO, 'public, max-age=86400, must-revalidate'],
        ] as const;

        for (const site of SITES) {
          for (const prefix of site.prefixes) {
            for (const [path, content, cacheControl] of files) {
              const label = `${site.label}: ${prefix}${path}`;
              const response = await request(site, `${prefix}${path}`);

              expect(response.status, label).toBe(200);
              expect(response.headers.get('Cache-Control'), label).toBe(
                cacheControl,
              );
              expect(await response.text(), label).toBe(content);
            }
          }
        }
      });

      test('redirects a folder to its URL with a slash', async () => {
        const query = '?a=1&b=%2F&c=//evil.example';
        for (const site of SITES) {
          for (const prefix of site.prefixes) {
            for (const method of ['GET', 'HEAD']) {
              const label = `${site.label}: ${method} ${prefix}/demo`;
              const response = await request(site, `${prefix}/demo${query}`, {
                method,
              });

              expect(response.status, label).toBe(301);
              expect(response.headers.get('Location'), label).toBe(
                `${site.prefix}/demo/${query}`,
              );
              expect(response.headers.get('Cache-Control'), label).toBe(
                'public, max-age=86400, must-revalidate',
              );
            }
          }
        }
      });

      test('does not return the file with a trailing slash', async () => {
        const files = [
          ['/robots.txt/', ROBOTS],
          ['/report/', REPORT],
          ['/report.html/', REPORT],
          ['/public/', PUBLIC_HTML],
        ] as const;
        for (const site of SITES) {
          for (const prefix of site.prefixes) {
            for (const [path, content] of files) {
              const label = `${site.label}: ${prefix}${path}`;
              const response = await request(site, `${prefix}${path}`);

              // For `never`, Astro removes the slash of any path.
              expect(response.status, label).toBe(
                site.trailingSlash === 'never' ? 301 : 404,
              );
              expect(await response.text(), label).not.toBe(content);
            }
          }
        }
      });

      test('returns an endpoint under the URL that Astro prefers', async () => {
        for (const site of SITES) {
          if (site.trailingSlash !== 'always') continue;
          for (const prefix of site.prefixes) {
            for (const path of ['/data/', '/report.v1-beta/']) {
              const label = `${site.label}: ${prefix}${path}`;
              const response = await request(site, `${prefix}${path}`);

              expect(response.status, label).toBe(200);
              expect(await response.text(), label).toBe(ENDPOINT);
            }
          }
        }
      });

      test('keeps outside files out of reach', async () => {
        const paths = [
          '/link.txt',
          '/link.txt/',
          '/..%2f..%2f..%2fsecret.txt',
          '/..%2f..%2f..%2fsecret.txt/',
          '/%2e%2e%2f%2e%2e%2f%2e%2e%2fsecret.txt',
        ];
        for (const site of SITES) {
          for (const prefix of site.prefixes) {
            for (const path of paths) {
              const label = `${site.label}: ${prefix}${path}`;
              const response = await request(site, `${prefix}${path}`);

              expect(response.status, label).not.toBe(200);
              expect(await response.text(), label).not.toContain(SECRET);
            }
          }
        }
      });
    });
  });

  describe('other path', () => {
    describe('request', () => {
      test('returns the error page for an unknown path', async () => {
        for (const site of SITES) {
          const paths = [
            ...site.prefixes.map((prefix) => `${prefix}/unknown`),
            // The page `/tags/index` does not stand for its folder.
            ...site.prefixes.map((prefix) => `${prefix}/tags`),
            '/docs-old/unknown',
            '/docs-old',
          ];
          for (const path of paths) {
            for (const slash of ['', '/']) {
              const url = `${path}${slash}`;
              if (isPreferred(site, slash)) {
                await expectNotFound(site, url);
                continue;
              }
              // Astro redirects to the preferred form before it looks for a route.
              const label = `${site.label}: ${url}`;
              const response = await request(site, url);
              const target = response.headers.get('Location') ?? '';
              expect(response.status, label).toBe(301);
              expect(target, label).toBe(`${path}${slash ? '' : '/'}`);
              await expectNotFound(site, target, label);
            }
          }
        }
      });

      test('leaves error pages below the base to Astro', async () => {
        for (const site of SITES) {
          const direct = await request(site, '/404');
          expect(direct.status, site.label).toBe(200);

          if (site.prefix) await expectNotFound(site, '/docs/404.html');
        }
      });

      test('renders an on-demand page', async () => {
        for (const site of SITES) {
          const slash = site.trailingSlash === 'always' ? '/' : '';
          for (const prefix of site.prefixes) {
            const response = await request(site, `${prefix}/live${slash}`);

            expect(response.headers.get('x-astro-cache')).toBe('BYPASS');
            expect(await response.text(), site.label).toBe(ON_DEMAND);
          }
        }
      });
    });
  });
});
