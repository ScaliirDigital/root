import { decodePathname } from '../paths.ts';

function parameterName(parameter: string): string {
  // URLSearchParams drops one leading `?`, which can be part of the name.
  const [name = ''] = new URLSearchParams(`?${parameter}`).keys();
  return name;
}

/**
 * Build the cache key of a page from the path and the query string of its URL.
 *
 * Both stay encoded as in the request, so an encoded `?` in the path cannot
 * pass for the start of a query. Parameters are sorted by name. Those with the
 * same name keep their order, because a page can depend on it.
 */
export function buildPageCacheKey({
  pathname,
  search,
}: Pick<URL, 'pathname' | 'search'>): string {
  if (!search) return pathname;
  const parameters = search
    .slice(1)
    .split('&')
    .map((parameter) => ({ parameter, name: parameterName(parameter) }))
    .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))
    .map(({ parameter }) => parameter);
  return `${pathname}?${parameters.join('&')}`;
}

/** Whether a cache key belongs to a decoded path, with any query string. */
export function isKeyOfPath(key: string, pathname: string): boolean {
  const [keyPath = ''] = key.split('?', 1);
  return decodePathname(keyPath) === pathname;
}
