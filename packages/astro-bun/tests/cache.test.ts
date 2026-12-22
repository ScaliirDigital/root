import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { bundleServer, startServer, stopServers } from './fixture.ts';

/**
 * Modules that exist only inside an Astro build. Every response names the URL
 * that it was rendered for.
 */
const ASTRO_MODULES = {
  'virtual:@scale.digital/astro-bun/config': `
    export default {
      cache: {
        maxByteSize: 1024 * 1024,
        maxDiskByteSize: 1024 * 1024,
        warmOnInit: false,
      },
      imageEndpointRoute: '/_image',
      host: '127.0.0.1',
      port: 0,
    };
  `,
  'astro/env/setup': 'export function setGetEnv() {}',
  'astro/app/entrypoint': `
    export function createApp() {
      return {
        adapterLogger: { info() {}, options: {} },
        match() {},
        async render(request) {
          const { pathname, search } = new URL(request.url);
          const cacheControl =
            pathname === '/_image' ? 'public, max-age=60' : 's-maxage=60';
          return new Response(pathname + search, {
            headers: { 'Cache-Control': cacheControl },
          });
        },
      };
    }
  `,
};

let root: string;
let origin: string;

/** Request a path and expect the page that was rendered for `renderedFor`. */
async function expectPage(
  path: string,
  status: 'HIT' | 'MISS',
  renderedFor = path,
): Promise<void> {
  const response = await fetch(`${origin}${path}`);
  expect(await response.text(), path).toBe(renderedFor);
  expect(response.headers.get('x-astro-cache'), path).toBe(status);
}

/** Expect that each path gets its own page, rendered first and then stored. */
async function expectSeparatePages(paths: string[]): Promise<void> {
  for (const path of paths) await expectPage(path, 'MISS');
  for (const path of paths) await expectPage(path, 'HIT');
}

beforeAll(async () => {
  root = await mkdtemp(join(tmpdir(), 'astro-bun-cache-'));
  const adapterDir = join(root, 'dist', 'server', '.astro-bun-adapter');
  await mkdir(join(root, 'dist', 'client'), { recursive: true });
  await mkdir(adapterDir, { recursive: true });
  await writeFile(join(adapterDir, 'static-manifest.json'), '{}');
  await writeFile(join(adapterDir, 'build-id'), 'test');
  await bundleServer(root, ASTRO_MODULES);
  origin = await startServer(root, 'production');
});

afterAll(async () => {
  await stopServers();
  await rm(root, { recursive: true, force: true });
});

// The tests share one cache, so each of them uses its own paths.
describe('Server', () => {
  describe('request cached page', () => {
    test('returns the page of each query string', async () => {
      await expectSeparatePages(['/blog', '/blog?page=1', '/blog?page=2']);
    });

    test('ignores the order of different parameters', async () => {
      await expectPage('/order?a=1&b=2', 'MISS');
      await expectPage('/order?b=2&a=1', 'HIT', '/order?a=1&b=2');
    });

    test('keeps the order of repeated parameters', async () => {
      await expectSeparatePages(['/tags?tag=a&tag=b', '/tags?tag=b&tag=a']);
    });

    test('separates an encoded question mark from a query', async () => {
      await expectSeparatePages([
        '/question?page=2',
        '/question%3Fpage=2',
        '/_image?href=question.png',
        '/_image%3Fhref=question.png',
      ]);
    });

    test('treats a path that only starts like the image route as a page', async () => {
      await expectSeparatePages([
        '/_images?page=1',
        '/_images?page=2',
        '/_image/a?page=1',
        '/_image/a?page=2',
      ]);
    });
  });

  describe('request cached image', () => {
    test('ignores parameters that do not change the image', async () => {
      const path = '/_image?href=photo.png&w=100';
      await expectPage(path, 'MISS');
      await expectPage(`${path}&utm_source=mail`, 'HIT', path);
      await expectPage('/_image?href=photo.png&w=200', 'MISS');
    });
  });
});
