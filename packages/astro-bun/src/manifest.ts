import { createHash } from 'node:crypto';
import { readdir, readFile, writeFile } from 'node:fs/promises';
import { extname, join, relative } from 'node:path';
import type { AstroConfig } from 'astro';
import type { ManifestEntry, StaticManifest } from './types.ts';

/** Immutable cache for Vite-hashed assets, configurable for everything else. */
function getCacheControl(
  pathname: string,
  assetsPrefix: string,
  staticCacheControl: string,
): string {
  if (pathname.startsWith(`/${assetsPrefix}/`)) {
    return 'public, max-age=31536000, immutable';
  }
  return staticCacheControl;
}

/** Recursively collect all file paths under a directory. */
async function walk(dir: string): Promise<string[]> {
  const files: string[] = [];
  const entries = await readdir(dir, { withFileTypes: true });
  const tasks: Promise<string[]>[] = [];

  for (const entry of entries) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      tasks.push(walk(full));
    } else if (entry.isFile()) {
      files.push(full);
    }
  }

  const nested = await Promise.all(tasks);
  for (const list of nested) {
    for (const f of list) files.push(f);
  }

  return files;
}

/**
 * Derive the short pathname of an HTML file that is not a page from Astro.
 * `/about/index.html` → `/about`, `/index.html` → `/`, `/about.html` → `/about`
 */
function filePathToAlias(filePath: string): string {
  if (filePath.endsWith('/index.html')) {
    const route = filePath.slice(0, -'/index.html'.length);
    return route || '/';
  }
  if (filePath.endsWith('.html')) {
    return filePath.slice(0, -'.html'.length);
  }
  return filePath;
}

/** Find the file that Astro wrote for a page. */
function findPageFile(
  { path, isIndex }: PrerenderedRoute,
  format: BuildFormat,
  pathnames: Set<string>,
): string | undefined {
  const route = path === '/' ? '' : path;
  const flat = `${route}.html`;
  const nested = `${route}/index.html`;
  // `directory` writes only error pages flat, `preserve` only index pages nested.
  const isNested = format === 'directory' || (format === 'preserve' && isIndex);
  const candidates = isNested ? [nested, flat] : [flat, nested];
  return candidates.find((pathname) => pathnames.has(pathname));
}

/** Compare locales like Astro, which treats `en_US` and `en-us` alike. */
function normalizeLocale(locale: string): string {
  return locale.replaceAll('_', '-').toLowerCase();
}

/** Whether Astro uses the page of a route for errors, also for one locale. */
function isErrorPage(route: string, locales: Locales): boolean {
  const match = route.match(/^(?:\/([^/]+))?\/(?:404|500)$/);
  if (!match) return false;
  const segment = match[1];
  if (segment === undefined) return true;
  // Like Astro, the `path` of a locale object must match exactly.
  return locales.some((locale) =>
    typeof locale === 'string'
      ? normalizeLocale(locale) === normalizeLocale(segment)
      : locale.path === segment,
  );
}

/** Infer MIME type from a file path using Bun's built-in detection. */
const MIME_TYPES: Record<string, string> = {
  '.html': 'text/html',
  '.css': 'text/css',
  '.js': 'application/javascript',
  '.mjs': 'application/javascript',
  '.json': 'application/json',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.gif': 'image/gif',
  '.svg': 'image/svg+xml',
  '.webp': 'image/webp',
  '.avif': 'image/avif',
  '.ico': 'image/x-icon',
  '.woff': 'font/woff',
  '.woff2': 'font/woff2',
  '.ttf': 'font/ttf',
  '.otf': 'font/otf',
  '.xml': 'application/xml',
  '.txt': 'text/plain',
  '.webmanifest': 'application/manifest+json',
  '.pdf': 'application/pdf',
  '.mp4': 'video/mp4',
  '.webm': 'video/webm',
};

function getMimeType(filePath: string): string | undefined {
  return MIME_TYPES[extname(filePath)];
}

type BuildFormat = AstroConfig['build']['format'];
type Locales = NonNullable<AstroConfig['i18n']>['locales'];

/** A page or endpoint that Astro prerendered. */
export type PrerenderedRoute = {
  /** Decoded path without a trailing slash. */
  path: string;
  isPage: boolean;
  /** Whether it comes from an index file, such as `blog/index.astro`. */
  isIndex: boolean;
  headers: Record<string, string>;
};

type ManifestOptions = {
  clientDir: string;
  outDir: string;
  /** Name of the assets directory. */
  assetsPrefix: string;
  staticCacheControl: string;
  format: BuildFormat;
  routes?: PrerenderedRoute[];
  /** Paths of prerendered endpoints that Astro links with a trailing slash. */
  slashEndpoints?: string[];
  /** Locales of the site, which can have their own error pages. */
  locales?: Locales;
};

/**
 * Walk the client build directory and write a static manifest with
 * pre-computed headers for each file (ETag, Content-Type, Cache-Control).
 */
export async function generateStaticManifest({
  clientDir,
  outDir,
  assetsPrefix,
  staticCacheControl,
  format,
  routes = [],
  slashEndpoints = [],
  locales = [],
}: ManifestOptions): Promise<void> {
  const files = await walk(clientDir);
  const pathnames = new Set(
    files.map((file) => `/${relative(clientDir, file)}`),
  );
  const routesByFile = new Map<string, PrerenderedRoute>();
  for (const route of routes) {
    const pathname = route.isPage
      ? findPageFile(route, format, pathnames)
      : route.path;
    if (pathname) routesByFile.set(pathname, route);
  }

  const entries = await Promise.all(
    files.map(async (filePath) => {
      const content = await readFile(filePath);
      const hash = createHash('sha256')
        .update(content)
        .digest('hex')
        .slice(0, 16);

      const pathname = `/${relative(clientDir, filePath)}`;
      const contentType = getMimeType(filePath);
      // `Headers` ignores case, so route headers replace the defaults.
      const headers = new Headers({
        'Cache-Control': getCacheControl(
          pathname,
          assetsPrefix,
          staticCacheControl,
        ),
      });
      const routeHeaders = routesByFile.get(pathname)?.headers ?? {};
      for (const [name, value] of Object.entries(routeHeaders)) {
        headers.set(name, value);
      }
      headers.set('Content-Length', String(content.byteLength));
      if (contentType) headers.set('Content-Type', contentType);
      headers.delete('ETag');

      const entry: ManifestEntry = {
        // The server reads `ETag` by this exact name.
        headers: { ...Object.fromEntries(headers), ETag: `"${hash}"` },
        filePath: relative(clientDir, filePath),
      };
      return [pathname, entry] as const;
    }),
  );

  // If two files fit a path, the exact file wins, then the page.
  const aliases: StaticManifest = {};
  const pages: StaticManifest = {};
  const exactFiles: StaticManifest = {};
  for (const [pathname, entry] of entries) {
    const route = routesByFile.get(pathname);
    if (!route?.isPage) {
      exactFiles[pathname] = entry;
      // `/report.html` also serves under `/report`, `/demo/index.html` under
      // `/demo/`. The root is no folder, because its path needs no redirect.
      const alias = filePathToAlias(pathname);
      const isFolder = alias !== '/' && pathname.endsWith('/index.html');
      aliases[alias] = isFolder ? { ...entry, type: 'folder' } : entry;
      continue;
    }

    // `/about/index.html` also serves under its route `/about`
    const isError = isErrorPage(route.path, locales);
    exactFiles[pathname] = isError ? { ...entry, type: 'errorPage' } : entry;
    pages[route.path] = { ...entry, type: isError ? 'errorPage' : 'page' };
  }
  const manifest: StaticManifest = { ...aliases, ...pages, ...exactFiles };

  for (const pathname of slashEndpoints) {
    const entry = manifest[pathname];
    if (entry) manifest[`${pathname}/`] = entry;
  }

  await writeFile(
    join(outDir, 'static-manifest.json'),
    JSON.stringify(manifest),
  );
}
