import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { generateStaticManifest } from '../manifest.ts';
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
  routeHeaders?: Record<string, Record<string, string>>,
): Promise<StaticManifest> {
  const clientDir = join(root, 'client');
  for (const [name, content] of Object.entries(files)) {
    const path = join(clientDir, name);
    await mkdir(dirname(path), { recursive: true });
    await writeFile(path, content);
  }
  await generateStaticManifest(
    clientDir,
    root,
    '_astro',
    routeHeaders,
    DEFAULT_CACHE_CONTROL,
  );
  return JSON.parse(await readFile(join(root, 'static-manifest.json'), 'utf8'));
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
  describe('set headers', () => {
    test('contains one content type when Astro supplies it in lower case', async () => {
      const manifest = await generateManifest(
        { 'about/index.html': '<p>About</p>' },
        { '/about': { 'content-type': 'text/html; charset=utf-8' } },
      );

      expect(headerValues(manifest['/about'], 'content-type')).toEqual([
        'text/html',
      ]);
    });

    test('replaces the default cache header with the one of the route', async () => {
      const manifest = await generateManifest(
        { 'about/index.html': 'About', 'contact.html': 'Contact' },
        { '/about': { 'cache-control': 'no-store' } },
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
        { '/': { 'content-security-policy': policy } },
      );

      expect(headerValues(manifest['/'], 'content-security-policy')).toEqual([
        policy,
      ]);
    });

    test('derives the length and tag from the content', async () => {
      const content = 'Grüße';
      const manifest = await generateManifest(
        { 'a.txt': content, 'b.txt': content, 'c.txt': 'other' },
        { '/a.txt': { 'content-length': '1', etag: '"route"' } },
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

  describe('list page', () => {
    test('offers the page under its file path and its route', async () => {
      const manifest = await generateManifest({
        'index.html': 'Home',
        'about/index.html': 'About',
        'contact.html': 'Contact',
      });
      const pages = [
        ['index.html', '/'],
        ['about/index.html', '/about'],
        ['contact.html', '/contact'],
      ] as const;

      for (const [filePath, route] of pages) {
        expect(manifest[`/${filePath}`]?.filePath).toBe(filePath);
        expect(manifest[route]).toEqual(manifest[`/${filePath}`]);
      }
      expect(Object.keys(manifest)).toHaveLength(6);
    });
  });
});
