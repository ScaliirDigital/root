import { describe, expect, test } from 'bun:test';
import { findStaticMatches } from '../lookup.ts';
import type { AdapterOptions, ManifestEntry } from '../types.ts';

type Options = Pick<AdapterOptions, 'base' | 'trailingSlash'>;

function entry(filePath: string, type?: ManifestEntry['type']): ManifestEntry {
  return { filePath, headers: {}, type };
}

const manifest = new Map([
  ['/', entry('index.html', 'page')],
  ['/index.html', entry('index.html')],
  ['/about', entry('about.html', 'page')],
  ['/about.html', entry('about.html')],
  ['/docs/about', entry('docs/about.html', 'page')],
  ['/what?#%', entry('what?#%.html', 'page')],
  ['/robots.txt', entry('robots.txt')],
  ['/report', entry('report.html')],
  ['/demo', entry('demo/index.html', 'folder')],
  ['/demo/index.html', entry('demo/index.html')],
  ['/404', entry('404.html', 'errorPage')],
  ['/404.html', entry('404.html', 'errorPage')],
]);

/** The file or the redirect of each match, in order. */
function find(pathname: string, options: Partial<Options> = {}): string[] {
  return findStaticMatches(manifest, pathname, {
    base: '',
    trailingSlash: 'ignore',
    ...options,
  }).map(({ filePath, redirectTo }) =>
    redirectTo ? `${filePath} -> ${redirectTo}` : filePath,
  );
}

describe('Lookup', () => {
  describe('page', () => {
    describe('find', () => {
      test('follows the trailing slash setting', () => {
        const cases = [
          ['ignore', ['about.html'], ['about.html']],
          ['always', ['about.html -> /about/'], ['about.html']],
          ['never', ['about.html'], ['about.html -> /about']],
        ] as const;

        for (const [trailingSlash, bare, slash] of cases) {
          expect(find('/about', { trailingSlash }), trailingSlash).toEqual([
            ...bare,
          ]);
          expect(find('/about/', { trailingSlash }), trailingSlash).toEqual([
            ...slash,
          ]);
        }
      });

      test('never redirects the root', () => {
        for (const trailingSlash of ['ignore', 'always', 'never'] as const) {
          for (const base of ['', '/docs']) {
            expect(find('/', { base, trailingSlash })).toEqual(['index.html']);
          }
        }
      });

      test('redirects the home page below the base', () => {
        const base = '/docs';

        expect(find('/docs', { base, trailingSlash: 'always' })[0]).toBe(
          'index.html -> /docs/',
        );
        expect(find('/docs/', { base, trailingSlash: 'never' })[0]).toBe(
          'index.html -> /docs',
        );
      });

      test('adds the base to the redirect of a path without it', () => {
        const options = { base: '/docs', trailingSlash: 'always' } as const;

        expect(find('/about', options)).toEqual(['about.html -> /docs/about/']);
      });

      test('encodes the redirect', () => {
        expect(
          find('/what?#%', { base: '/café', trailingSlash: 'always' }),
        ).toEqual(['what?#%.html -> /caf%C3%A9/what%3F%23%25/']);
      });

      test('prefers the page below the base', () => {
        expect(find('/docs/about', { base: '/docs' })).toEqual([
          'about.html',
          'docs/about.html',
        ]);
      });
    });
  });

  describe('folder', () => {
    describe('find', () => {
      test('always redirects to the path with a slash', () => {
        for (const trailingSlash of ['ignore', 'always', 'never'] as const) {
          for (const base of ['', '/docs']) {
            const options = { base, trailingSlash };
            const redirect = `demo/index.html -> ${base}/demo/`;

            expect(find('/demo', options)).toEqual([redirect]);
            expect(find('/demo/', options)).toEqual(['demo/index.html']);
            expect(find(`${base}/demo`, options)[0]).toBe(redirect);
            expect(find(`${base}/demo/`, options)[0]).toBe('demo/index.html');
          }
        }
      });
    });
  });

  describe('file', () => {
    describe('find', () => {
      test('never redirects a file', () => {
        for (const trailingSlash of ['ignore', 'always', 'never'] as const) {
          for (const file of ['robots.txt', 'about.html', 'index.html']) {
            expect(find(`/${file}`, { trailingSlash })).toEqual([file]);
          }
          expect(find('/robots.txt/', { trailingSlash })).toEqual([
            'robots.txt/',
          ]);
        }
      });

      test('offers a short path only without a slash', () => {
        for (const trailingSlash of ['ignore', 'always', 'never'] as const) {
          expect(find('/report', { trailingSlash })).toEqual(['report.html']);
          expect(find('/report/', { trailingSlash })).toEqual(['report/']);
        }
      });

      test('offers a home page that is not from Astro at the base', () => {
        const files = new Map([['/', entry('index.html')]]);
        const options = { base: '/docs', trailingSlash: 'always' } as const;

        for (const path of ['/docs', '/docs/']) {
          const [match] = findStaticMatches(files, path, options);
          expect(match?.filePath, path).toBe('index.html');
          expect(match?.redirectTo, path).toBeUndefined();
        }
      });

      test('keeps a path that only starts like the base', () => {
        expect(find('/docs-old/a.txt', { base: '/docs' })).toEqual([
          'docs-old/a.txt',
        ]);
      });

      test('offers an error page only without base and slash', () => {
        const base = '/docs';

        expect(find('/404', { base, trailingSlash: 'always' })).toEqual([
          '404.html',
        ]);
        expect(find('/404/', { base })).toEqual(['404/']);
        expect(find('/docs/404.html', { base })).toEqual(['docs/404.html']);
      });
    });
  });
});
