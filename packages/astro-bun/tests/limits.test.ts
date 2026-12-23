import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { bundleServer, startServer, stopServers } from './fixture.ts';

const DEFAULT_BODY_SIZE = 128 * 1024 * 1024;
const BODY_SIZE = 1000;
const SMALLER_ACTION_SIZE = 500;
const LARGER_ACTION_SIZE = 2000;

/**
 * Bun looks for idle connections every 4 seconds, so a timeout of 1 second ends
 * a connection after 4 seconds at the latest. The pause has to be longer.
 */
const PAUSE = 4500;
const PAUSE_TEST_TIMEOUT = 15_000;

type Site = {
  /** Values of the adapter options. */
  maxRequestBodySize?: number;
  idleTimeout?: number;
  trustedProxies?: string[];
  /** Value of `security.actionBodySizeLimit` in Astro. */
  actionBodySizeLimit?: number;
};

/** The tests connect from 127.0.0.1. */
const SITES = {
  default: {},
  limited: {
    maxRequestBodySize: BODY_SIZE,
    idleTimeout: 1,
    actionBodySizeLimit: SMALLER_ACTION_SIZE,
  },
  proxied: {
    maxRequestBodySize: BODY_SIZE,
    idleTimeout: 1,
    trustedProxies: ['127.0.0.1'],
    actionBodySizeLimit: LARGER_ACTION_SIZE,
  },
  patient: { idleTimeout: 20 },
  endless: { idleTimeout: 0 },
} satisfies Record<string, Site>;

type SiteName = keyof typeof SITES;

let root: string;
const origins = {} as Record<SiteName, string>;

/**
 * Modules that exist only inside an Astro build. The app is the real one from
 * Astro, with endpoints that read a body or pause, and one action.
 */
function astroModules({ actionBodySizeLimit, ...options }: Site) {
  const resolveAstro = (path: string) =>
    JSON.stringify(fileURLToPath(import.meta.resolve(path)));
  return {
    'virtual:@scale.digital/astro-bun/config': `
      export default ${JSON.stringify({
        cache: false,
        imageEndpointRoute: '/_image',
        host: '127.0.0.1',
        port: 0,
        ...options,
      })};
    `,
    'astro/env/setup': 'export function setGetEnv() {}',
    'virtual:astro:actions/options':
      'export const shouldAppendTrailingSlash = false;',
    'astro/app/entrypoint': `
      import { App } from ${resolveAstro('astro/app')};
      import { defineAction } from ${resolveAstro('astro/actions/runtime/entrypoints/server.js')};
      import * as actionEndpoint from ${resolveAstro('astro/actions/runtime/entrypoints/route.js')};

      const endpoints = {
        '/body': {
          POST: async ({ request }) => new Response(await request.text()),
        },
        '/unread': { POST: () => new Response('unread') },
        '/slow': {
          GET: async () => {
            await Bun.sleep(${PAUSE});
            return new Response('first second');
          },
        },
        '/stream': {
          GET: () => new Response(new ReadableStream({
            async start(controller) {
              controller.enqueue('first ');
              await Bun.sleep(${PAUSE});
              // The connection may be gone.
              try {
                controller.enqueue('second');
                controller.close();
              } catch {}
            },
          })),
        },
        '/_actions/[...path]': actionEndpoint,
      };

      function createRoute(route) {
        const isAction = route.startsWith('/_actions');
        return {
          routeData: {
            route,
            component: route,
            pathname: isAction ? undefined : route,
            pattern: isAction ? /^\\/_actions(?:\\/(.*?))?\\/?$/ : new RegExp('^' + route + '/?$'),
            segments: isAction
              ? [
                  [{ content: '_actions', dynamic: false, spread: false }],
                  [{ content: '...path', dynamic: true, spread: true }],
                ]
              : [[{ content: route.slice(1), dynamic: false, spread: false }]],
            params: isAction ? ['...path'] : [],
            type: 'endpoint',
            prerender: false,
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
        actions: async () => ({
          server: { measure: defineAction({ handler: (input) => input.length }) },
        }),
        actionBodySizeLimit: ${actionBodySizeLimit},
        // Rejected requests must not fill the test output.
        logger: () => ({ default: { write() {} } }),
        routes: Object.keys(endpoints).map(createRoute),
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

/** Build and start a site in a directory of its own. */
async function startSite(name: SiteName): Promise<string> {
  const siteDir = join(root, name);
  const adapterDir = join(siteDir, 'dist', 'server', '.astro-bun-adapter');
  await mkdir(join(siteDir, 'dist', 'client'), { recursive: true });
  await mkdir(adapterDir, { recursive: true });
  await writeFile(join(adapterDir, 'static-manifest.json'), '{}');
  await bundleServer(siteDir, astroModules(SITES[name]));
  return startServer(siteDir, 'production');
}

type Framing = 'known length' | 'chunked';
const FRAMINGS: Framing[] = ['known length', 'chunked'];

/** Send a body with a `Content-Length` header or in chunks without one. */
function send(
  site: SiteName,
  path: string,
  body: string,
  framing: Framing,
): Promise<Response> {
  const middle = body.length / 2;
  return fetch(`${origins[site]}${path}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body:
      framing === 'known length'
        ? body
        : new ReadableStream({
            start(controller) {
              controller.enqueue(body.slice(0, middle));
              controller.enqueue(body.slice(middle));
              controller.close();
            },
          }),
  });
}

/** Announce a body without sending it, and return the status of the answer. */
async function announceBody(site: SiteName, size: number): Promise<string> {
  const { hostname, port } = new URL(origins[site]);
  const { promise, resolve } = Promise.withResolvers<string>();
  const socket = await Bun.connect({
    hostname,
    port: Number(port),
    socket: {
      data: (_, data) => resolve(data.toString().slice(9, 12)),
      close: () => resolve('closed'),
    },
  });
  socket.write(
    `POST /unread HTTP/1.1\r\nHost: ${hostname}\r\nContent-Length: ${size}\r\n\r\n`,
  );
  const status = await promise;
  socket.end();
  return status;
}

/** Read a page up to its end or to the loss of the connection. */
async function readPage(site: SiteName, path: string) {
  let text = '';
  try {
    // On a reused connection, the client would repeat a lost request.
    const response = await fetch(`${origins[site]}${path}`, {
      keepalive: false,
    });
    for await (const chunk of response.body ?? []) {
      text += Buffer.from(chunk).toString();
    }
    return { text, complete: true };
  } catch {
    return { text, complete: false };
  }
}

/** Read the slow and the streamed page of several sites at the same time. */
function readPages(sites: SiteName[]) {
  return Promise.all(
    sites.map(async (site) => {
      const [slow, stream] = await Promise.all([
        readPage(site, '/slow'),
        readPage(site, '/stream'),
      ]);
      return { site, slow, stream };
    }),
  );
}

beforeAll(async () => {
  root = await mkdtemp(join(tmpdir(), 'astro-bun-limits-'));
  for (const name of Object.keys(SITES) as SiteName[]) {
    origins[name] = await startSite(name);
  }
});

afterAll(async () => {
  await stopServers();
  await rm(root, { recursive: true, force: true });
});

describe('Server', () => {
  describe('body', () => {
    describe('receive', () => {
      test('passes a body within the limit on unchanged', async () => {
        const body = 'ab'.repeat(BODY_SIZE / 2);

        for (const site of ['default', 'limited', 'proxied'] as const) {
          for (const framing of FRAMINGS) {
            const response = await send(site, '/body', body, framing);

            expect(response.status, `${site} ${framing}`).toBe(200);
            expect(await response.text(), `${site} ${framing}`).toBe(body);
          }
        }
      });

      test('rejects a larger body and keeps running', async () => {
        const body = 'a'.repeat(BODY_SIZE + 1);

        for (const site of ['limited', 'proxied'] as const) {
          for (const framing of FRAMINGS) {
            const rejected = await send(site, '/body', body, framing);
            expect(rejected.status, `${site} ${framing}`).toBe(413);

            const next = await send(site, '/body', 'next', framing);
            expect(await next.text(), `${site} ${framing}`).toBe('next');
          }
        }
      });

      test('accepts up to 128 MiB by default', async () => {
        expect(await announceBody('default', DEFAULT_BODY_SIZE)).toBe('200');
        expect(await announceBody('default', DEFAULT_BODY_SIZE + 1)).toBe(
          '413',
        );
      });

      test('rejects an unread body only with a known length', async () => {
        const body = 'a'.repeat(BODY_SIZE + 1);

        const known = await send('limited', '/unread', body, 'known length');
        const chunked = await send('limited', '/unread', body, 'chunked');

        expect(known.status).toBe(413);
        expect(chunked.status).toBe(200);
      });
    });
  });

  describe('action', () => {
    describe('call', () => {
      test('applies the smaller of both limits', async () => {
        // The smaller limit is the one of Astro in the first site and the one of
        // the adapter in the second. Only Astro describes the error in JSON.
        const cases = [
          ['limited', SMALLER_ACTION_SIZE, 'application/json'],
          ['proxied', BODY_SIZE, null],
        ] as const;

        for (const [site, limit, contentType] of cases) {
          for (const framing of FRAMINGS) {
            const message = `${site} ${framing}`;
            // The quotes of the JSON string count too.
            const path = '/_actions/measure';
            const largest = JSON.stringify('a'.repeat(limit - 2));
            const larger = JSON.stringify('a'.repeat(limit - 1));

            const accepted = await send(site, path, largest, framing);
            expect(accepted.status, message).toBe(200);

            const rejected = await send(site, path, larger, framing);
            expect(rejected.status, message).toBe(413);
            expect(rejected.headers.get('Content-Type'), message).toBe(
              contentType,
            );
          }
        }
      });
    });
  });

  describe('page', () => {
    describe('wait for', () => {
      test(
        'closes the connection only after the timeout',
        async () => {
          const [closed, open] = await Promise.all([
            readPages(['limited', 'proxied']),
            readPages(['default', 'patient', 'endless']),
          ]);

          for (const { site, slow, stream } of closed) {
            expect(slow, site).toEqual({ text: '', complete: false });
            expect(stream, site).toEqual({ text: 'first ', complete: false });
          }
          const page = { text: 'first second', complete: true };
          for (const { site, slow, stream } of open) {
            expect(slow, site).toEqual(page);
            expect(stream, site).toEqual(page);
          }
        },
        PAUSE_TEST_TIMEOUT,
      );
    });
  });
});
