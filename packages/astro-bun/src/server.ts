import { readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import options from 'virtual:@scale.digital/astro-bun/config';
import { App } from 'astro/app';
import { createApp } from 'astro/app/entrypoint';
import { setGetEnv } from 'astro/env/setup';
import { registerCache } from './cache';
import { buildImageCacheKey } from './cache/images.ts';
import { buildForwardedKeySuffix, buildPageCacheKey } from './cache/pages.ts';
import { createCacheServer } from './cache/serve.ts';
import { resolveCompressed } from './compression/serve.ts';
import { findStaticMatches } from './lookup.ts';
import { decodePathname, findAdapterDir, isServableFile } from './paths.ts';
import { applyForwardedHeaders, createProxyMatcher } from './proxies.ts';
import type { AdapterOptions, CacheServer, ManifestEntry } from './types.ts';

const CACHE_HEADER = 'x-astro-cache';

setGetEnv((key) => process.env[key]);

// --- Auto-start ---
const config = options as AdapterOptions;

// Astro 6: createApp() loads the manifest
// internally via the build-emitted entrypoint.
const app = createApp();
const logger = app.adapterLogger;

// Resolve paths at runtime relative to this entrypoint file.
// Config values are relative paths from the server entrypoint's location.
const entryDir = dirname(fileURLToPath(import.meta.url));
const adapterDir = findAdapterDir(entryDir);
const clientDir = resolve(dirname(adapterDir), '..', 'client');

const staticManifest = new Map<string, ManifestEntry>(
  Object.entries(
    JSON.parse(readFileSync(join(adapterDir, 'static-manifest.json'), 'utf-8')),
  ),
);

/** The image route as it appears in the path of a request URL. */
const imageEndpointPath = new URL(config.imageEndpointRoute, 'http://localhost')
  .pathname;

/** Responses that contain a prerendered error page. The cache skips them. */
const errorPageResponses = new WeakSet<Response>();

/** The static default as it appears in the manifest, normalized by `Headers`. */
const staticCacheControl = new Headers({
  'Cache-Control': config.staticCacheControl,
}).get('Cache-Control');

/**
 * Read the prerendered error page that Astro asks for by URL. Only the path of
 * the URL counts: the page always comes from the client directory. The output
 * form that Astro asks for wins over the other one. Throws if there is no such
 * file, and Astro then sends its response without a body.
 */
async function readErrorPage(url: string): Promise<Response> {
  const pathname = decodePathname(app.removeBase(new URL(url).pathname));
  const route = pathname?.replace(/(\/index)?\.html$/, '');
  const pagePaths = [`${route}.html`, `${route}/index.html`];
  if (pathname?.endsWith('/index.html')) pagePaths.reverse();

  for (const pagePath of pagePaths) {
    const fullPath = join(clientDir, pagePath);
    if (!isServableFile(clientDir, fullPath)) continue;

    const headers = new Headers(staticManifest.get(pagePath)?.headers);
    headers.delete('ETag');
    // Keep a `Cache-Control` that Astro generated for the page.
    if (headers.get('Cache-Control') === staticCacheControl) {
      headers.delete('Cache-Control');
    }
    return new Response(Bun.file(fullPath), { headers });
  }

  throw new Error(`No prerendered error page for ${url}`);
}

/** A request URL without a query that names the file of an error page. */
const ERROR_PAGE_URL = /^[^?]*\/(404|500)(\/index)?\.html$/;

/**
 * Astro fails instead of asking for the error page when the request URL equals
 * the URL of that page. A client can cause this with the `Host` header. An
 * empty query keeps the two URLs apart.
 */
function separateFromErrorPage(request: Request): Request {
  return ERROR_PAGE_URL.test(request.url)
    ? new Request(`${request.url}?`, request)
    : request;
}

const ssrHandler = async (
  incoming: Request,
  clientAddress?: string,
): Promise<Response> => {
  const request = separateFromErrorPage(incoming);
  let hasErrorPage = false;

  const response = await app.render(request, {
    addCookieHeader: true,
    routeData: app.match(request),
    clientAddress,
    prerenderedErrorPageFetch: async (url) => {
      const page = await readErrorPage(url);
      hasErrorPage = true;
      return page;
    },
  });

  if (hasErrorPage) errorPageResponses.add(response);
  return response;
};

const isTrustedProxy = config.trustedProxies?.length
  ? createProxyMatcher(config.trustedProxies)
  : undefined;

/** Without `security.allowedDomains`, Astro does not restrict the host. */
function isAllowedHost(host: string, protocol: string): boolean {
  const allowedDomains = app.getAllowedDomains();
  return (
    !allowedDomains?.length ||
    App.validateForwardedHost(host, allowedDomains, protocol)
  );
}

/**
 * Without listed proxies, Astro applies forwarded headers from any sender that
 * `security.allowedDomains` accepts. The request URL does not show them.
 */
function appliesForwardedHeaders(): boolean {
  return !isTrustedProxy && Boolean(app.getAllowedDomains()?.length);
}

function buildCacheKey(url: URL, headers: Headers): string {
  const isImage = url.pathname === imageEndpointPath;
  const imageKey = isImage
    ? buildImageCacheKey(url.pathname, url.searchParams)
    : undefined;
  if (imageKey && !config.imagesDependOnHost) return imageKey;

  const key = imageKey ? `${url.origin}${imageKey}` : buildPageCacheKey(url);
  return appliesForwardedHeaders()
    ? `${key}${buildForwardedKeySuffix(headers)}`
    : key;
}

let cacheServer: CacheServer | undefined;
if (config.cache) {
  const buildId = readFileSync(join(adapterDir, 'build-id'), 'utf-8').trim();
  const cacheDir = config.cache.cacheDir ?? join(adapterDir, 'cache');
  cacheServer = createCacheServer({
    origin: ssrHandler,
    isStorable: (response) => !errorPageResponses.has(response),
    maxByteSize: config.cache.maxByteSize,
    maxDiskByteSize: config.cache.maxDiskByteSize,
    cacheDir,
    buildId,
    warmOnInit: config.cache.warmOnInit,
    imageEndpointRoute: imageEndpointPath,
  });
  registerCache(cacheServer.cache);

  const shutdown = () => {
    cacheServer
      ?.shutdown()
      .catch((err: unknown) => console.error('Cache flush failed:', err))
      .finally(() => process.exit(0));
  };
  process.on('SIGTERM', shutdown);
  process.on('SIGINT', shutdown);
}

const port = Number(process.env.PORT || config.port || 4321);
const host =
  process.env.HOST ??
  (typeof config.host === 'boolean'
    ? config.host
      ? '0.0.0.0'
      : 'localhost'
    : config.host);

/** Answer with a file from the client directory or a redirect to its URL. */
function serveStatic(
  request: Request,
  pathname: string,
  search: string,
): Response | undefined {
  const match = findStaticMatches(staticManifest, pathname, config).find(
    ({ filePath }) => isServableFile(clientDir, join(clientDir, filePath)),
  );
  if (!match) return undefined;

  const { entry, redirectTo } = match;
  const headers = new Headers(entry?.headers);
  if (entry) headers.set(CACHE_HEADER, 'STATIC');

  if (redirectTo) {
    // The redirect may be cached as long as its target, and not forever.
    const redirectHeaders = new Headers({
      Location: `${redirectTo}${search}`,
      'Cache-Control': headers.get('Cache-Control') ?? 'no-cache',
      [CACHE_HEADER]: 'STATIC',
    });
    return new Response(null, { status: 301, headers: redirectHeaders });
  }

  if (entry && request.headers.get('if-none-match') === entry.headers.ETag) {
    headers.delete('Content-Length');
    headers.delete('Content-Type');
    return new Response(null, { status: 304, headers });
  }

  const { path, encoding } = resolveCompressed(
    clientDir,
    join(clientDir, match.filePath),
    request.headers.get('accept-encoding') ?? '',
  );
  if (encoding) {
    headers.set('Content-Encoding', encoding);
    headers.delete('Content-Length');
  }
  if (entry || encoding) headers.set('Vary', 'Accept-Encoding');
  return new Response(Bun.file(path), { headers });
}

export const server = Bun.serve({
  port,
  hostname: host,
  maxRequestBodySize: config.maxRequestBodySize,
  idleTimeout: config.idleTimeout,
  async fetch(incoming, server) {
    const address = server.requestIP(incoming)?.address;
    const { request, clientAddress } = isTrustedProxy
      ? applyForwardedHeaders(incoming, {
          address,
          isTrustedProxy,
          isAllowedHost,
        })
      : { request: incoming, clientAddress: address };
    const url = new URL(request.url);
    const pathname = decodePathname(url.pathname);
    if (pathname === undefined) {
      return new Response('Bad Request', { status: 400 });
    }

    if (request.method === 'GET' || request.method === 'HEAD') {
      const response = serveStatic(request, pathname, url.search);
      if (response) return response;
    }

    if (!cacheServer || request.method !== 'GET') {
      const response = await ssrHandler(request, clientAddress);
      response.headers.set(CACHE_HEADER, 'BYPASS');
      return response;
    }

    const cacheKey = buildCacheKey(url, request.headers);
    return cacheServer(request, cacheKey, clientAddress);
  },
});

logger.info(`Server listening on http://${host}:${port}`);
// Suppress noisy "Internal Warning: route cache overwritten" — upstream Astro
// bug where the route cache is re-set on every SSR request for dynamic routes.
// We can't filter just that one message via the logger API, so we drop the
// log level to 'error' after our own startup info is printed.
logger.options.level = 'error';
