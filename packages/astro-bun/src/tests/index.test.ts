import { afterEach, beforeEach, describe, expect, mock, test } from 'bun:test';
import {
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  rm,
  writeFile,
} from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import type { AstroConfig, AstroIntegration, RouteToHeaders } from 'astro';
import { mergeConfig } from 'astro/config';
import bun from '../index.ts';
import type { AdapterOptions } from '../types.ts';

const VIRTUAL_MODULE_ID = 'virtual:@scale.digital/astro-bun/config';

type Command = 'dev' | 'build';
type ConfigPlugin = {
  name: string;
  resolveId: (id: string) => string | undefined;
  load: (id: string) => string | undefined;
};

let root: string;
let clientDir: string;
let adapterDir: string;

beforeEach(async () => {
  // The space and the umlaut cover project paths that a URL encodes.
  root = await mkdtemp(join(tmpdir(), 'astro bun café-'));
  clientDir = join(root, 'dist', 'client');
  adapterDir = join(root, 'dist', 'server', '.astro-bun-adapter');
  await mkdir(clientDir, { recursive: true });
});

afterEach(async () => {
  await rm(root, { recursive: true, force: true });
});

/** The part of the Astro config that the integration reads. */
function createConfig(overrides: object = {}): AstroConfig {
  const outDir = pathToFileURL(join(root, 'dist/'));
  return {
    outDir,
    base: '/',
    trailingSlash: 'ignore',
    build: {
      client: new URL('client/', outDir),
      server: new URL('server/', outDir),
      assets: '_astro',
      format: 'directory',
    },
    image: { endpoint: { route: '/_image' } },
    server: { host: false, port: 4321 },
    vite: {},
    ...overrides,
  } as unknown as AstroConfig;
}

async function runHook(
  integration: AstroIntegration,
  name: keyof AstroIntegration['hooks'],
  options: object,
): Promise<void> {
  const hook = integration.hooks[name] as
    | ((options: object) => unknown)
    | undefined;
  if (!hook) throw new Error(`The integration has no hook ${name}`);
  await hook(options);
}

/** Run both config hooks and return the config that Astro continues with. */
async function setUp(
  integration: AstroIntegration,
  { command = 'build' as Command, config = createConfig() } = {},
) {
  let merged = config;
  await runHook(integration, 'astro:config:setup', {
    command,
    config,
    updateConfig(changes: object) {
      merged = mergeConfig(merged, changes);
      return merged;
    },
  });
  const setAdapter = mock();
  await runHook(integration, 'astro:config:done', {
    config: merged,
    setAdapter,
  });
  return { config: merged, setAdapter };
}

function findPlugin(config: AstroConfig): ConfigPlugin {
  const plugins = config.vite.plugins as unknown as ConfigPlugin[];
  const plugin = plugins.find(
    ({ name }) => name === '@scale.digital/astro-bun/config',
  );
  if (!plugin) throw new Error('The config plugin is missing');
  return plugin;
}

/** Read the options as the server entrypoint imports them. */
function readServerOptions(config: AstroConfig): AdapterOptions {
  const plugin = findPlugin(config);
  const code = plugin.load(plugin.resolveId(VIRTUAL_MODULE_ID) ?? '') ?? '';
  return JSON.parse(code.replace('export default ', ''));
}

/** Run the last build hook and return its log messages. */
async function finishBuild(integration: AstroIntegration): Promise<string[]> {
  const messages: string[] = [];
  await runHook(integration, 'astro:build:done', {
    logger: { info: (message: string) => messages.push(message) },
  });
  return messages;
}

async function readManifest() {
  return JSON.parse(
    await readFile(join(adapterDir, 'static-manifest.json'), 'utf8'),
  );
}

describe('Adapter', () => {
  describe('session', () => {
    describe('set up', () => {
      test('keeps sessions disabled', async () => {
        const { config } = await setUp(bun(), {
          config: createConfig({ session: false }),
        });

        expect(config.session).toBe(false);
      });

      test('keeps the configured driver and its settings', async () => {
        const { config } = await setUp(bun(), {
          config: createConfig({ session: { driver: 'redis', ttl: 60 } }),
        });

        expect(config.session).toEqual({ driver: 'redis', ttl: 60 });
      });

      test('adds the default driver when none is configured', async () => {
        const without = await setUp(bun());
        const withLifetime = await setUp(bun(), {
          config: createConfig({ session: { ttl: 60 } }),
        });

        expect(without.config.session).toEqual({ driver: 'fs-lite' });
        expect(withLifetime.config.session).toEqual({
          driver: 'fs-lite',
          ttl: 60,
        });
      });
    });
  });

  describe('cache', () => {
    describe('set up', () => {
      test('turns the cache off in dev mode', async () => {
        const { config } = await setUp(bun({ cache: true }), {
          command: 'dev',
        });

        expect(readServerOptions(config).cache).toBe(false);
      });

      test('leaves the cache off by default', async () => {
        const { config } = await setUp(bun());

        expect(readServerOptions(config).cache).toBe(false);
      });

      test('uses defaults for missing settings', async () => {
        const enabled = await setUp(bun({ cache: true }));
        const customized = await setUp(
          bun({
            cache: {
              maxDiskByteSize: 1024,
              cacheDir: '/cache',
              warmOnInit: true,
            },
          }),
        );

        expect(readServerOptions(enabled.config).cache).toEqual({
          maxByteSize: 50 * 1024 * 1024,
          maxDiskByteSize: 512 * 1024 * 1024,
          warmOnInit: false,
        });
        expect(readServerOptions(customized.config).cache).toEqual({
          maxByteSize: 50 * 1024 * 1024,
          maxDiskByteSize: 1024,
          cacheDir: '/cache',
          warmOnInit: true,
        });
      });
    });
  });

  describe('trusted proxy', () => {
    describe('set up', () => {
      test('leaves the option off by default', async () => {
        const { config } = await setUp(bun());

        expect(readServerOptions(config).trustedProxies).toBeUndefined();
      });

      test('passes the entries to the server', async () => {
        const trustedProxies = ['127.0.0.1', '::1', '10.0.0.0/8'];
        const { config } = await setUp(bun({ trustedProxies }));

        expect(readServerOptions(config).trustedProxies).toEqual(
          trustedProxies,
        );
      });

      test('stops at an invalid entry', async () => {
        const trustedProxies = ['127.0.0.1', 'localhost'];

        for (const command of ['dev', 'build'] as const) {
          await expect(
            setUp(bun({ trustedProxies }), { command }),
            command,
          ).rejects.toThrow('Invalid entry "localhost"');
        }
      });
    });
  });

  describe('connection limit', () => {
    describe('set up', () => {
      test('leaves the defaults to Bun', async () => {
        const { config } = await setUp(bun());

        const options = readServerOptions(config);
        expect(options).not.toHaveProperty('maxRequestBodySize');
        expect(options).not.toHaveProperty('idleTimeout');
      });

      test('passes the smallest and largest values to the server', async () => {
        const cases = [
          { maxRequestBodySize: 1, idleTimeout: 0 },
          { maxRequestBodySize: Number.MAX_SAFE_INTEGER, idleTimeout: 255 },
        ];

        for (const limits of cases) {
          const { config } = await setUp(bun(limits));

          expect(readServerOptions(config)).toMatchObject(limits);
        }
      });

      test('stops at an invalid value', async () => {
        const invalid = [-1, 1.5, Number.NaN, Infinity, '10', null, true, 5n];
        const cases = [
          {
            name: 'maxRequestBodySize',
            values: [...invalid, 0, Number.MAX_SAFE_INTEGER + 1],
            range: 'from 1 to 9007199254740991',
          },
          {
            name: 'idleTimeout',
            values: [...invalid, 256],
            range: 'from 0 to 255',
          },
        ];

        for (const { name, values, range } of cases) {
          for (const value of values) {
            for (const command of ['dev', 'build'] as const) {
              await expect(
                setUp(bun({ [name]: value }), { command }),
                `${command} ${name} ${value}`,
              ).rejects.toThrow(
                `for the astro-bun option "${name}". Use a whole number ${range}.`,
              );
            }
          }
        }
      });
    });
  });

  describe('image', () => {
    describe('set up', () => {
      test('selects the image endpoint for the command', async () => {
        const entrypoints = {
          dev: 'astro/assets/endpoint/dev',
          build: 'astro/assets/endpoint/node',
        };

        for (const command of ['dev', 'build'] as const) {
          const { config } = await setUp(bun(), {
            command,
            config: createConfig({ image: { endpoint: {} } }),
          });

          expect(config.image.endpoint).toEqual({
            route: '_image',
            entrypoint: entrypoints[command],
          });
        }
      });

      test('adds a leading slash to the image route', async () => {
        const routes = [
          ['images', '/images'],
          ['/_image', '/_image'],
        ] as const;

        for (const [route, expected] of routes) {
          const { config } = await setUp(bun(), {
            config: createConfig({ image: { endpoint: { route } } }),
          });

          expect(readServerOptions(config).imageEndpointRoute).toBe(expected);
        }
      });

      test('shares images between hosts only with its own endpoint', async () => {
        const cases = [
          [undefined, false],
          ['astro/assets/endpoint/node', false],
          ['astro/assets/endpoint/generic', true],
          ['./src/image-endpoint.ts', true],
        ] as const;

        for (const [entrypoint, expected] of cases) {
          const { config } = await setUp(bun(), {
            config: createConfig({ image: { endpoint: { entrypoint } } }),
          });

          expect(readServerOptions(config).imagesDependOnHost, entrypoint).toBe(
            expected,
          );
        }
      });
    });
  });

  describe('server', () => {
    describe('connect', () => {
      test('registers the server and preview entrypoints', async () => {
        const { setAdapter } = await setUp(bun());

        expect(setAdapter).toHaveBeenCalledTimes(1);
        expect(setAdapter).toHaveBeenCalledWith(
          expect.objectContaining({
            name: '@scale.digital/astro-bun',
            serverEntrypoint: '@scale.digital/astro-bun/server.js',
            previewEntrypoint: '@scale.digital/astro-bun/preview',
          }),
        );
      });

      test('passes the server settings to the entrypoint', async () => {
        const config = createConfig({
          server: { host: '0.0.0.0', port: 8080 },
        });
        config.build.assets = 'static';
        const done = await setUp(bun({ staticCacheControl: 'no-cache' }), {
          config,
        });

        expect(readServerOptions(done.config)).toMatchObject({
          host: '0.0.0.0',
          port: 8080,
          assets: 'static',
          staticCacheControl: 'no-cache',
        });
      });

      test('passes the base without its trailing slash', async () => {
        const cases = [
          ['/', ''],
          ['/docs', '/docs'],
          ['/docs/', '/docs'],
        ] as const;

        for (const [base, expected] of cases) {
          const { config } = await setUp(bun(), {
            config: createConfig({ base, trailingSlash: 'always' }),
          });

          expect(readServerOptions(config), base).toMatchObject({
            base: expected,
            trailingSlash: 'always',
          });
        }
      });

      test('ignores unrelated modules', async () => {
        const { config } = await setUp(bun());
        const plugin = findPlugin(config);

        expect(plugin.resolveId('other')).toBeUndefined();
        expect(plugin.load('other')).toBeUndefined();
      });
    });
  });

  describe('build', () => {
    describe('finish', () => {
      test('writes the manifest, the build id and compressed assets', async () => {
        await writeFile(join(clientDir, 'index.html'), '<p>Home</p>');
        const integration = bun();
        await setUp(integration);

        const messages = await finishBuild(integration);

        expect(Object.keys(await readManifest()).sort()).toEqual([
          '/',
          '/index.html',
        ]);
        expect(await readFile(join(adapterDir, 'build-id'), 'utf8')).toMatch(
          /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/,
        );
        expect((await readdir(clientDir)).sort()).toEqual([
          'index.html',
          'index.html.br',
          'index.html.gz',
        ]);
        expect(messages).toEqual([
          expect.stringContaining('Compressed 1 assets'),
        ]);
      });

      test('writes no compressed assets when compression is off', async () => {
        await writeFile(join(clientDir, 'index.html'), '<p>Home</p>');
        const integration = bun({ compress: false });
        await setUp(integration);

        const messages = await finishBuild(integration);

        expect((await readdir(adapterDir)).sort()).toEqual([
          'build-id',
          'static-manifest.json',
        ]);
        expect(await readdir(clientDir)).toEqual(['index.html']);
        expect(messages).toEqual([]);
      });

      test('adds the headers of a route to the manifest', async () => {
        await writeFile(join(clientDir, 'index.html'), '<p>Home</p>');
        const policy = "default-src 'self'";
        const routeToHeaders = new Map([
          [
            '/',
            {
              headers: new Headers({ 'Content-Security-Policy': policy }),
              route: { type: 'page' },
            },
          ],
        ]) as unknown as RouteToHeaders;
        const integration = bun();
        await setUp(integration);
        await runHook(integration, 'astro:build:generated', { routeToHeaders });

        await finishBuild(integration);

        const manifest = await readManifest();
        expect(manifest['/'].headers['content-security-policy']).toBe(policy);
      });

      test('matches the routes that Astro ends with a slash', async () => {
        await mkdir(join(clientDir, 'tags'));
        await writeFile(join(clientDir, 'tags', 'red.html'), '<p>Red</p>');
        await writeFile(join(clientDir, 'data'), 'data');
        await writeFile(join(clientDir, 'report.v1-beta'), 'report');
        await writeFile(join(clientDir, 'feed.json'), '{}');
        const headers = new Headers({ 'X-Route': 'yes' });
        const routeToHeaders = new Map([
          ['/tags/red/', { headers, route: { type: 'page' } }],
          ['/data/', { headers, route: { type: 'endpoint' } }],
          ['/report.v1-beta', { headers, route: { type: 'endpoint' } }],
          ['/feed.json', { headers, route: { type: 'endpoint' } }],
        ]) as unknown as RouteToHeaders;
        const integration = bun();
        await setUp(integration, {
          config: createConfig({ trailingSlash: 'always' }),
        });
        await runHook(integration, 'astro:build:generated', { routeToHeaders });

        await finishBuild(integration);

        const manifest = await readManifest();
        const paths = [
          '/tags/red',
          '/data',
          '/data/',
          '/report.v1-beta/',
          '/feed.json',
        ];
        for (const path of paths) {
          expect(manifest[path].headers['x-route'], path).toBe('yes');
        }
        expect(manifest).not.toHaveProperty(['/feed.json/']);
      });

      test('finds the file of an index page like Astro', async () => {
        await mkdir(join(clientDir, 'blog'));
        await writeFile(join(clientDir, 'blog', 'index.html'), 'Nested');
        await writeFile(join(clientDir, 'blog.html'), 'Flat');
        const cases = [
          ['src/pages/blog/index.astro', 'project', 'blog/index.html'],
          ['src/pages/blog.astro', 'project', 'blog.html'],
          // Astro never treats an injected route as an index page.
          ['node_modules/blog/index.astro', 'external', 'blog.html'],
        ] as const;

        for (const [entrypoint, origin, filePath] of cases) {
          const route = { type: 'page', entrypoint, origin };
          const routeToHeaders = new Map([
            ['/blog', { headers: new Headers(), route }],
          ]) as unknown as RouteToHeaders;
          const integration = bun();
          const config = createConfig();
          await setUp(integration, {
            config: {
              ...config,
              build: { ...config.build, format: 'preserve' },
            },
          });
          await runHook(integration, 'astro:build:generated', {
            routeToHeaders,
          });

          await finishBuild(integration);

          const manifest = await readManifest();
          expect(manifest['/blog'].filePath, entrypoint).toBe(filePath);
        }
      });

      test('marks the error pages of all locales', async () => {
        const routeToHeaders = new Map();
        for (const locale of ['de', 'en-us', 'fr']) {
          await mkdir(join(clientDir, locale));
          await writeFile(join(clientDir, locale, '404.html'), 'Not found');
          routeToHeaders.set(`/${locale}/404`, {
            headers: new Headers(),
            route: { type: 'page' },
          });
        }
        const integration = bun();
        await setUp(integration, {
          config: createConfig({
            i18n: {
              locales: ['de', 'en-US', { path: 'fr', codes: ['fr-CA'] }],
            },
          }),
        });
        await runHook(integration, 'astro:build:generated', { routeToHeaders });

        await finishBuild(integration);

        const manifest = await readManifest();
        expect(manifest['/de/404'].type).toBe('errorPage');
        expect(manifest['/en-us/404'].type).toBe('errorPage');
        expect(manifest['/fr/404'].type).toBe('errorPage');
      });

      test('writes nothing without a completed setup', async () => {
        const messages = await finishBuild(bun());

        expect((await readdir(root, { recursive: true })).sort()).toEqual([
          'dist',
          join('dist', 'client'),
        ]);
        expect(messages).toEqual([]);
      });
    });
  });
});
