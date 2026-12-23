import type { AdapterOptions, ManifestEntry } from './types.ts';

/** A file to answer a request with, if it exists and may be served. */
export type StaticMatch = {
  /** Relative file path within client dir. */
  filePath: string;
  /** Missing for a file that the build did not list. */
  entry?: ManifestEntry;
  /** Encoded path to redirect to instead of sending the file. */
  redirectTo?: string;
};

/** Encode a decoded path for a `Location` header. */
function encodePath(path: string): string {
  return encodeURI(path).replace(/[?#]/g, encodeURIComponent);
}

/** Match a path that is relative to the base. The base itself is `''`. */
function matchPath(
  manifest: Map<string, ManifestEntry>,
  path: string,
  isBelowBase: boolean,
  { base, trailingSlash }: Pick<AdapterOptions, 'base' | 'trailingSlash'>,
): StaticMatch | undefined {
  const entry = manifest.get(path || '/');
  if (entry && entry.type !== 'page' && entry.type !== 'folder') {
    // Astro answers for error pages below the base, with their own status.
    if (entry.type === 'errorPage' && isBelowBase) return undefined;
    return { filePath: entry.filePath, entry };
  }

  const hasSlash = path.endsWith('/');
  const route = hasSlash ? path.slice(0, -1) : path;
  const target = manifest.get(route || '/');
  if (target?.type !== 'page' && target?.type !== 'folder') {
    return { filePath: path.slice(1) };
  }

  const match = { filePath: target.filePath, entry: target };
  const isRoot = path === '/' && !isBelowBase;
  // Relative links in the file of a folder only work with the slash.
  const slashRule = target.type === 'folder' ? 'always' : trailingSlash;
  const wantsSlash = slashRule === 'always';
  if (isRoot || slashRule === 'ignore' || hasSlash === wantsSlash) {
    return match;
  }
  // Always with the base, because a proxy may have removed it. Built from the
  // manifest and not from the request, so it cannot lead to another host.
  const location = `${base}${route}${wantsSlash ? '/' : ''}`;
  return { ...match, redirectTo: encodePath(location) };
}

/**
 * List the files that a decoded path can stand for, best match first. A path
 * below the base counts without it first, and then as it is.
 *
 * Callers must check each file with `isServableFile`.
 */
export function findStaticMatches(
  manifest: Map<string, ManifestEntry>,
  pathname: string,
  options: Pick<AdapterOptions, 'base' | 'trailingSlash'>,
): StaticMatch[] {
  const { base } = options;
  const isBelowBase =
    Boolean(base) && (pathname === base || pathname.startsWith(`${base}/`));

  return [
    isBelowBase
      ? matchPath(manifest, pathname.slice(base.length), true, options)
      : undefined,
    matchPath(manifest, pathname, false, options),
  ].filter((match) => match !== undefined);
}
