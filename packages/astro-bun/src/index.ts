import { randomUUID } from 'node:crypto';
import { mkdir, writeFile } from 'node:fs/promises';
import { join, parse } from 'node:path';
import { fileURLToPath } from 'node:url';
import { inspect } from 'node:util';
import type {
  AstroAdapter,
  AstroConfig,
  AstroIntegration,
  IntegrationResolvedRoute,
  RouteToHeaders,
} from 'astro';
import { compressStaticAssets } from './compression/index.ts';
import { generateStaticManifest, type PrerenderedRoute } from './manifest.ts';
import { createProxyMatcher } from './proxies.ts';
import type { AdapterOptions } from './types.ts';

export type { AdapterOptions } from './types.ts';

const VIRTUAL_MODULE_ID = 'virtual:@scale.digital/astro-bun/config';
const RESOLVED_VIRTUAL_MODULE_ID = `\0${VIRTUAL_MODULE_ID}`;

/**
 * Image endpoint for builds. It does not use the host of the request, so its
 * images are the same for all hosts.
 */
const NODE_IMAGE_ENDPOINT = 'astro/assets/endpoint/node';

function getAdapter(): AstroAdapter {
  return {
    name: '@scale.digital/astro-bun',
    serverEntrypoint: '@scale.digital/astro-bun/server.js',
    previewEntrypoint: '@scale.digital/astro-bun/preview',
    entrypointResolution: 'auto',
    adapterFeatures: {
      buildOutput: 'server',
      edgeMiddleware: false,
      staticHeaders: true,
    },
    supportedAstroFeatures: {
      hybridOutput: 'stable',
      staticOutput: 'stable',
      serverOutput: 'stable',
      sharpImageService: 'stable',
      envGetSecret: 'stable',
    },
  };
}

export type CacheConfig = {
  maxByteSize?: number;
  maxDiskByteSize?: number;
  cacheDir?: string;
  warmOnInit?: boolean;
};

type BunAdapterConfig = {
  staticCacheControl?: string;
  cache?: boolean | CacheConfig;
  compress?: boolean;
  /**
   * Addresses and CIDR ranges of the reverse proxies whose `X-Forwarded-For`,
   * `X-Forwarded-Proto` and `X-Forwarded-Host` headers count.
   */
  trustedProxies?: string[];
  /** Largest accepted request body in bytes. Defaults to 128 MiB. */
  maxRequestBodySize?: number;
  /**
   * Seconds without traffic until a connection is closed, up to 255. This also
   * covers pages that take longer to render. `0` turns it off. Defaults to 10.
   */
  idleTimeout?: number;
};

/**
 * Throws if an option is set to anything but a whole number in the range. Bun
 * reports some of these values only when the server starts, and others never.
 */
function checkWholeNumber(
  name: 'maxRequestBodySize' | 'idleTimeout',
  value: unknown,
  min: number,
  max: number,
): void {
  if (value === undefined) return;
  if (Number.isInteger(value) && Number(value) >= min && Number(value) <= max) {
    return;
  }
  throw new Error(
    `Invalid value ${inspect(value)} for the astro-bun option "${name}". Use a whole number from ${min} to ${max}.`,
  );
}

function removeTrailingSlash(path: string): string {
  return path.endsWith('/') ? path.slice(0, -1) : path;
}

/** Whether Astro sees a file extension, and so never appends a slash. */
function hasFileExtension(path: string): boolean {
  return /\/[^/]+\.\w+$/.test(path);
}

/**
 * Whether Astro treats a route as an index page. Astro does not pass on its own
 * `isIndex`, which is only set for index files in the pages directory.
 */
function isIndexRoute({
  entrypoint,
  origin,
}: IntegrationResolvedRoute): boolean {
  return origin === 'project' && parse(entrypoint).name === 'index';
}

export default function bun(
  adapterConfig?: BunAdapterConfig,
): AstroIntegration {
  const staticCacheControl =
    adapterConfig?.staticCacheControl ??
    'public, max-age=86400, must-revalidate';
  const compress = adapterConfig?.compress ?? true;
  const trustedProxies = adapterConfig?.trustedProxies;
  const maxRequestBodySize = adapterConfig?.maxRequestBodySize;
  const idleTimeout = adapterConfig?.idleTimeout;

  let config: AstroConfig | undefined;
  let command: string | undefined;
  let adapterDir: string | undefined;
  let routeToHeaders: RouteToHeaders | undefined;
  let adapterOptions: AdapterOptions | undefined;

  return {
    name: '@scale.digital/astro-bun',
    hooks: {
      'astro:config:setup': (options) => {
        command = options.command;
        const { updateConfig, config: currentConfig } = options;
        updateConfig({
          build: {
            redirects: false,
          },
          image: {
            endpoint: {
              route: currentConfig.image.endpoint.route ?? '_image',
              entrypoint:
                currentConfig.image.endpoint.entrypoint ??
                (options.command === 'dev'
                  ? 'astro/assets/endpoint/dev'
                  : NODE_IMAGE_ENDPOINT),
            },
          },
          session:
            currentConfig.session === false
              ? false
              : { driver: currentConfig.session?.driver ?? 'fs-lite' },
          vite: {
            ssr: {
              ...(options.command !== 'dev' && {
                noExternal: true,
                external: ['sharp'],
              }),
            },
            plugins: [
              {
                name: '@scale.digital/astro-bun/config',
                resolveId(id) {
                  if (id === VIRTUAL_MODULE_ID)
                    return RESOLVED_VIRTUAL_MODULE_ID;
                },
                load(id) {
                  if (id === RESOLVED_VIRTUAL_MODULE_ID) {
                    return `export default ${JSON.stringify(adapterOptions ?? {})}`;
                  }
                },
              },
            ],
          },
        });
      },
      'astro:config:done': ({ setAdapter, config: doneConfig }) => {
        config = doneConfig;
        const isDevMode = command === 'dev';
        // Throws for an invalid entry, so that a mistake stops the build.
        if (trustedProxies) createProxyMatcher(trustedProxies);
        checkWholeNumber(
          'maxRequestBodySize',
          maxRequestBodySize,
          1,
          Number.MAX_SAFE_INTEGER,
        );
        checkWholeNumber('idleTimeout', idleTimeout, 0, 255);
        const cacheConfig: CacheConfig =
          typeof adapterConfig?.cache === 'object' ? adapterConfig.cache : {};

        const relativeAdapterDir = '.astro-bun-adapter';
        const serverPath = fileURLToPath(new URL(doneConfig.build.server));
        adapterDir = join(serverPath, relativeAdapterDir);

        adapterOptions = {
          host: doneConfig.server.host,
          port: doneConfig.server.port,
          // Relative paths from the server entrypoint. Resolved at runtime.
          // Entrypoint lives in dist/server/, client in dist/client/, adapter artifacts in dist/server/.astro-bun-adapter/
          client: '../client',
          server: '.',
          adapterDir: relativeAdapterDir,
          assets: doneConfig.build.assets,
          base: removeTrailingSlash(doneConfig.base),
          trailingSlash: doneConfig.trailingSlash,
          staticCacheControl,
          imageEndpointRoute: doneConfig.image.endpoint.route.startsWith('/')
            ? doneConfig.image.endpoint.route
            : `/${doneConfig.image.endpoint.route}`,
          imagesDependOnHost:
            doneConfig.image.endpoint.entrypoint !== NODE_IMAGE_ENDPOINT,
          cache:
            !isDevMode && adapterConfig?.cache
              ? {
                  maxByteSize: cacheConfig.maxByteSize ?? 50 * 1024 * 1024,
                  maxDiskByteSize:
                    cacheConfig.maxDiskByteSize ?? 512 * 1024 * 1024,
                  cacheDir: cacheConfig.cacheDir,
                  warmOnInit: cacheConfig.warmOnInit ?? false,
                }
              : false,
          trustedProxies,
          maxRequestBodySize,
          idleTimeout,
        };

        setAdapter(getAdapter());
      },
      'astro:build:generated': ({ routeToHeaders: rth }) => {
        routeToHeaders = rth;
      },
      'astro:build:done': async ({ logger }) => {
        if (!config || !adapterDir) return;

        const clientDir = fileURLToPath(
          new URL(config.build.client, config.outDir),
        );
        await mkdir(adapterDir, { recursive: true });

        const routes: PrerenderedRoute[] = [];
        const slashEndpoints: string[] = [];
        for (const [pathname, { headers, route }] of routeToHeaders ?? []) {
          // Astro ends the paths of dynamic routes with a slash for `always`.
          const path = removeTrailingSlash(pathname) || '/';
          const isPage = route.type !== 'endpoint';
          routes.push({
            path,
            isPage,
            isIndex: isIndexRoute(route),
            headers: Object.fromEntries(headers),
          });
          if (
            config.trailingSlash === 'always' &&
            !isPage &&
            !hasFileExtension(path)
          ) {
            slashEndpoints.push(path);
          }
        }

        await generateStaticManifest({
          clientDir,
          outDir: adapterDir,
          assetsPrefix: config.build.assets,
          staticCacheControl,
          format: config.build.format,
          routes,
          slashEndpoints,
          locales: config.i18n?.locales,
        });

        if (compress) {
          const start = performance.now();
          const { fileCount, bytesSaved } =
            await compressStaticAssets(clientDir);
          const elapsed = ((performance.now() - start) / 1000).toFixed(2);
          const savedKiB = Math.round(bytesSaved / 1024);
          logger.info(
            `Compressed ${fileCount} assets (saved ~${savedKiB} KiB) in ${elapsed}s.`,
          );
        }

        const buildId = randomUUID();
        await writeFile(join(adapterDir, 'build-id'), buildId);
      },
    },
  };
}
