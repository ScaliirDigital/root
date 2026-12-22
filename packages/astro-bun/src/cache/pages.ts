import { decodePathname } from '../paths.ts';

function parameterName(parameter: string): string {
  // URLSearchParams drops one leading `?`, which can be part of the name.
  const [name = ''] = new URLSearchParams(`?${parameter}`).keys();
  return name;
}

/**
 * Build the cache key of a page from the origin, the path and the query string
 * of its URL.
 *
 * The origin keeps a page from being served for another protocol, host or port.
 * Path and query stay encoded as in the request, so an encoded `?` in the path
 * cannot pass for the start of a query. Parameters are sorted by name. Those
 * with the same name keep their order, because a page can depend on it.
 */
export function buildPageCacheKey({
  origin,
  pathname,
  search,
}: Pick<URL, 'origin' | 'pathname' | 'search'>): string {
  if (!search) return `${origin}${pathname}`;
  const parameters = search
    .slice(1)
    .split('&')
    .map((parameter) => ({ parameter, name: parameterName(parameter) }))
    .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))
    .map(({ parameter }) => parameter);
  return `${origin}${pathname}?${parameters.join('&')}`;
}

/** Forwarded headers that Astro applies to the URL of a request. */
const FORWARDED_URL_HEADERS = [
  'x-forwarded-proto',
  'x-forwarded-host',
  'x-forwarded-port',
];

/**
 * Build the end of a cache key from the forwarded headers that can change the
 * URL of a page. As a URL fragment, it cannot pass for a path or a query.
 */
export function buildForwardedKeySuffix(headers: Headers): string {
  const values = new URLSearchParams();
  for (const name of FORWARDED_URL_HEADERS) {
    const value = headers.get(name);
    if (value !== null) values.set(name, value);
  }
  return values.size > 0 ? `#${values}` : '';
}

/** Read the encoded path of a cache key. */
export function readKeyPathname(key: string): string {
  // The key of an image that all hosts share has no origin.
  return new URL(key, 'http://localhost').pathname;
}

/** Whether a cache key belongs to a decoded path, for any host and query. */
export function isKeyOfPath(key: string, pathname: string): boolean {
  return decodePathname(readKeyPathname(key)) === pathname;
}
