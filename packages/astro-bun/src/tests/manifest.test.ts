import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { generateStaticManifest, type PrerenderedRoute } from '../manifest.ts';
import type { ManifestEntry, StaticManifest } from '../types.ts';

const DEFAULT_CACHE_CONTROL = 'public, max-age=123';

let root: string;

beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), 'astro-bun-manifest-'));
});

afterEach(async () => {
  await rm(root, { recursive: true, force: true });
});

/** Write the client files and return the manifest generated for them. */
async function generateManifest(
  files: Record<string, string>,
  options: Partial<Parameters<typeof generateStaticManifest>[0]> = {},
): Promise<StaticManifest> {
  const clientDir = join(root, 'client');
  for (const [name, content] of Object.entries(files)) {
    const path = join(clientDir, name);
    await mkdir(dirname(path), { recursive: true });
    await writeFile(path, content);
  }
  await generateStaticManifest({
    clientDir,
    outDir: root,
    assetsPrefix: '_astro',
    staticCacheControl: DEFAULT_CACHE_CONTROL,
    format: 'directory',
    ...options,
  });
  return JSON.parse(await readFile(join(root, 'static-manifest.json'), 'utf8'));
}

function page(
  path: string,
  headers: Record<string, string> = {},
  isIndex = false,
): PrerenderedRoute {
  return { path, isPage: true, isIndex, headers };
}

function endpoint(
  path: string,
  headers: Record<string, string> = {},
): PrerenderedRoute {
  return { path, isPage: false, isIndex: false, headers };
}

/** All values of a header in any case, because duplicates may differ in case. */
function headerValues(
  entry: ManifestEntry | undefined,
  name: string,
): string[] {
  return Object.entries(entry?.headers ?? {})
    .filter(([key]) => key.toLowerCase() === name)
    .map(([, value]) => value);
}

describe('Manifest', () => {
  describe('header', () => {
    describe('set', () => {
      test('contains one content type when Astro supplies it in lower case', async () => {
        const manifest = await generateManifest(
          { 'about/index.html': '<p>About</p>' },
          {
            routes: [
              page('/about', { 'content-type': 'text/html; charset=utf-8' }),
            ],
          },
        );

        expect(headerValues(manifest['/about'], 'content-type')).toEqual([
          'text/html',
        ]);
      });

      test('replaces the default cache header with the one of the route', async () => {
        const manifest = await generateManifest(
          { 'about/index.html': 'About', 'contact.html': 'Contact' },
          { routes: [page('/about', { 'cache-control': 'no-store' })] },
        );

        expect(headerValues(manifest['/about'], 'cache-control')).toEqual([
          'no-store',
        ]);
        expect(headerValues(manifest['/contact'], 'cache-control')).toEqual([
          DEFAULT_CACHE_CONTROL,
        ]);
      });

      test('marks hashed assets as immutable', async () => {
        const manifest = await generateManifest({
          '_astro/app.abc123.js': 'export {};',
          'robots.txt': 'User-agent: *',
        });

        expect(
          headerValues(manifest['/_astro/app.abc123.js'], 'cache-control'),
        ).toEqual(['public, max-age=31536000, immutable']);
        expect(headerValues(manifest['/robots.txt'], 'cache-control')).toEqual([
          DEFAULT_CACHE_CONTROL,
        ]);
      });

      test('keeps other headers of the route', async () => {
        const policy = "default-src 'self'";
        const manifest = await generateManifest(
          { 'index.html': 'Home' },
          { routes: [page('/', { 'content-security-policy': policy })] },
        );

        expect(headerValues(manifest['/'], 'content-security-policy')).toEqual([
          policy,
        ]);
      });

      test('derives the length and tag from the content', async () => {
        const content = 'Grüße';
        const manifest = await generateManifest(
          { 'a.txt': content, 'b.txt': content, 'c.txt': 'other' },
          {
            routes: [
              endpoint('/a.txt', { 'content-length': '1', etag: '"route"' }),
            ],
          },
        );
        const tags = headerValues(manifest['/a.txt'], 'etag');
        const otherTags = headerValues(manifest['/c.txt'], 'etag');
        const oneTag = [expect.stringMatching(/^"[0-9a-f]{16}"$/)];

        expect(headerValues(manifest['/a.txt'], 'content-length')).toEqual([
          String(Buffer.byteLength(content)),
        ]);
        expect(tags).toEqual(oneTag);
        // The server reads the tag by this exact name.
        expect(manifest['/a.txt']?.headers.ETag).toBe(tags[0]);
        expect(headerValues(manifest['/b.txt'], 'etag')).toEqual(tags);
        expect(otherTags).toEqual(oneTag);
        expect(otherTags).not.toEqual(tags);
      });

      test('omits the content type of an unknown file type', async () => {
        const manifest = await generateManifest({ 'data.unknown': 'data' });

        expect(manifest['/data.unknown']).toBeDefined();
        expect(headerValues(manifest['/data.unknown'], 'content-type')).toEqual(
          [],
        );
      });
    });
  });

  describe('page', () => {
    describe('list', () => {
      test('offers the page under its file path and its route', async () => {
        const manifest = await generateManifest(
          {
            'index.html': 'Home',
            'about/index.html': 'About',
            'contact.html': 'Contact',
          },
          { routes: [page('/'), page('/about'), page('/contact')] },
        );
        const pages = [
          ['index.html', '/'],
          ['about/index.html', '/about'],
          ['contact.html', '/contact'],
        ] as const;

        for (const [filePath, route] of pages) {
          expect(manifest[`/${filePath}`]?.filePath).toBe(filePath);
          expect(manifest[`/${filePath}`]?.type).toBeUndefined();
          expect(manifest[route]).toEqual({
            ...manifest[`/${filePath}`],
            type: 'page',
          } as ManifestEntry);
        }
        expect(Object.keys(manifest)).toHaveLength(6);
      });

      test('keeps the route of a page named index', async () => {
        const files = {
          directory: 'tags/index/index.html',
          file: 'tags/index.html',
          preserve: 'tags/index.html',
        };
        for (const format of ['directory', 'file', 'preserve'] as const) {
          await rm(join(root, 'client'), { recursive: true, force: true });
          const manifest = await generateManifest(
            { [files[format]]: 'Index' },
            { format, routes: [page('/tags/index', { 'x-route': 'yes' })] },
          );

          expect(manifest['/tags/index'], format).toMatchObject({
            filePath: files[format],
            type: 'page',
            headers: { 'x-route': 'yes' },
          });
          expect(manifest, format).not.toHaveProperty(['/tags']);
        }
      });

      test('prefers the page over a file with a similar name', async () => {
        const files = { 'about.html': 'Flat', 'about/index.html': 'Nested' };
        const cases = [
          ['directory', 'about/index.html'],
          ['file', 'about.html'],
        ] as const;

        for (const [format, filePath] of cases) {
          const manifest = await generateManifest(files, {
            format,
            routes: [page('/about')],
          });

          expect(manifest['/about'], format).toMatchObject({
            filePath,
            type: 'page',
          });
        }
      });

      test('keeps an index page and a public file apart', async () => {
        const files = { 'blog.html': 'Public', 'blog/index.html': 'Page' };
        const manifest = await generateManifest(files, {
          format: 'preserve',
          routes: [page('/blog', { 'x-route': 'yes' }, true)],
        });

        expect(manifest['/blog']).toMatchObject({
          filePath: 'blog/index.html',
          type: 'page',
          headers: { 'x-route': 'yes' },
        });
        expect(manifest['/blog.html']?.filePath).toBe('blog.html');
        expect(headerValues(manifest['/blog.html'], 'x-route')).toEqual([]);
      });

      test('ignores a page without a file', async () => {
        const manifest = await generateManifest(
          { 'a.txt': 'a' },
          { routes: [page('/empty')] },
        );

        expect(Object.keys(manifest)).toEqual(['/a.txt']);
      });

      test('marks the error pages of the site and its locales', async () => {
        const manifest = await generateManifest(
          {
            '404.html': 'Not found',
            '500/index.html': 'Failed',
            'de/404/index.html': 'Nicht gefunden',
            'en-us/404/index.html': 'Not found',
            'fr/500/index.html': 'Erreur',
            'ES/404/index.html': 'Other folder',
            'products/500.html': 'Product 500',
          },
          {
            locales: [
              'de',
              'en_US',
              { path: 'fr', codes: ['fr-CA'] },
              { path: 'es', codes: ['es-MX'] },
            ],
            routes: [
              '/404',
              '/500',
              '/de/404',
              '/en-us/404',
              '/fr/500',
              '/ES/404',
              '/products/500',
            ].map((path) => page(path)),
          },
        );
        const errorPaths = [
          '/404.html',
          '/404',
          '/500',
          '/de/404',
          '/en-us/404',
          '/fr/500',
        ];

        for (const path of errorPaths) {
          expect(manifest[path]?.type, path).toBe('errorPage');
        }
        expect(manifest['/ES/404']?.type).toBe('page');
        expect(manifest['/products/500']?.type).toBe('page');
      });
    });
  });

  describe('file', () => {
    describe('list', () => {
      test('does not treat other HTML files as pages', async () => {
        const manifest = await generateManifest(
          { 'public.html': 'Public', 'report.html': 'Report' },
          { routes: [endpoint('/report.html', { 'x-route': 'yes' })] },
        );

        for (const path of ['/public', '/report']) {
          expect(manifest[path]?.filePath).toBe(`${path.slice(1)}.html`);
          expect(manifest[path]).not.toHaveProperty('type');
        }
        expect(headerValues(manifest['/report.html'], 'x-route')).toEqual([
          'yes',
        ]);
      });
    });
  });

  describe('folder', () => {
    describe('list', () => {
      test('marks the index file of a folder that is not a page', async () => {
        const manifest = await generateManifest(
          {
            'index.html': 'Home',
            'demo/index.html': 'Demo',
            'about/index.html': 'About',
          },
          { routes: [page('/about')] },
        );

        expect(manifest['/demo']).toMatchObject({
          filePath: 'demo/index.html',
          type: 'folder',
        });
        expect(manifest['/about']?.type).toBe('page');
        for (const path of ['/', '/demo/index.html']) {
          expect(manifest[path], path).toBeDefined();
          expect(manifest[path], path).not.toHaveProperty('type');
        }
      });
    });
  });

  describe('endpoint', () => {
    describe('list', () => {
      test('offers the endpoint under its path with a slash', async () => {
        const manifest = await generateManifest(
          { data: 'data' },
          { slashEndpoints: ['/data', '/missing'] },
        );

        expect(Object.keys(manifest)).toEqual(['/data', '/data/']);
        expect(manifest['/data/']).toEqual(manifest['/data'] as ManifestEntry);
      });
    });
  });
});
