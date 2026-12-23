import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import {
  mkdir,
  mkdtemp,
  rm,
  symlink,
  unlink,
  writeFile,
} from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import {
  brotliCompressSync,
  brotliDecompressSync,
  gunzipSync,
  gzipSync,
} from 'node:zlib';
import { bundleServer, startServer, stopServers } from './fixture.ts';

const ASTRO_BODY = 'Rendered by the Astro stand-in';
const ROOT_SECRET = '{"name":"root-secret"}';
const SIBLING_SECRET = 'sibling-secret';

/** Modules that exist only inside an Astro build. */
const ASTRO_MODULES = {
  'virtual:@scale.digital/astro-bun/config': `
    export default {
      cache: false,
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
        render: () => new Response('${ASTRO_BODY}', { status: 404 }),
      };
    }
  `,
};

/** Files listed in the static manifest, by path in the client directory. */
const MANIFEST_ASSETS = {
  'listed asset.txt': 'listed asset with a space',
  'listed-größe.txt': 'listed asset with an umlaut',
  'listed-variant.txt': 'listed asset with an outside variant',
};

/** Files that the server finds only by looking at the disk. */
const UNLISTED_ASSETS = {
  'unlisted asset.txt': 'unlisted asset with a space',
  'unlisted-größe.txt': 'unlisted asset with an umlaut',
  'unlisted-variant.txt': 'unlisted asset with an outside variant',
};

const DELETED_ASSET = 'deleted.txt';
const LISTED_LINK = 'listed-link.txt';

let root: string;
let clientDir: string;
let development: string;
let production: string;

function manifestHeaders(name: string) {
  return {
    'Cache-Control': 'public, max-age=60',
    'Content-Type': 'text/x-listed',
    ETag: `"etag-${encodeURIComponent(name)}"`,
  };
}

async function writeFixture(): Promise<void> {
  const siblingDir = join(root, 'dist', 'client-foo');
  const adapterDir = join(root, 'dist', 'server', '.astro-bun-adapter');
  await mkdir(clientDir, { recursive: true });
  await mkdir(siblingDir);
  await mkdir(adapterDir, { recursive: true });

  const rootSecret = join(root, 'package.json');
  await writeFile(rootSecret, ROOT_SECRET);
  await writeFile(join(siblingDir, 'secret.txt'), SIBLING_SECRET);

  const assets = { ...MANIFEST_ASSETS, ...UNLISTED_ASSETS };
  for (const [name, content] of Object.entries(assets)) {
    await writeFile(join(clientDir, name), content);
    await writeFile(join(clientDir, `${name}.br`), brotliCompressSync(content));
    await writeFile(join(clientDir, `${name}.gz`), gzipSync(content));
  }
  await writeFile(
    join(clientDir, `${DELETED_ASSET}.br`),
    brotliCompressSync('leftover variant'),
  );

  for (const name of ['listed-variant.txt', 'unlisted-variant.txt']) {
    await unlink(join(clientDir, `${name}.br`));
    await symlink(rootSecret, join(clientDir, `${name}.br`));
  }
  await symlink(rootSecret, join(clientDir, 'outside-link.txt'));
  await symlink(rootSecret, join(clientDir, LISTED_LINK));
  await symlink(siblingDir, join(clientDir, 'outside-directory'));
  await symlink('unlisted asset.txt', join(clientDir, 'inside-link.txt'));

  const listed = [...Object.keys(MANIFEST_ASSETS), DELETED_ASSET, LISTED_LINK];
  const manifest = Object.fromEntries(
    listed.map((name) => [
      `/${name}`,
      { headers: manifestHeaders(name), filePath: name },
    ]),
  );
  await writeFile(
    join(adapterDir, 'static-manifest.json'),
    JSON.stringify(manifest),
  );
}

/**
 * Send a request to the development server. Compression is off unless the test
 * asks for it, and variants arrive as stored.
 */
function request(
  path: string,
  method = 'GET',
  headers: Record<string, string> = {},
): Promise<Response> {
  return fetch(`${development}${path}`, {
    method,
    headers: { 'Accept-Encoding': 'identity', ...headers },
    decompress: false,
  });
}

/** The unchecked path must reach a real file, or the test proves nothing. */
async function expectFileExists(path: string): Promise<void> {
  const file = Bun.file(join(clientDir, decodeURIComponent(path)));
  expect(await file.exists(), path).toBe(true);
}

async function expectAstroResponse(
  response: Response,
  path: string,
): Promise<void> {
  expect(response.status, path).toBe(404);
  expect(response.headers.get('x-astro-cache'), path).toBe('BYPASS');
  expect(await response.text(), path).toBe(ASTRO_BODY);
}

beforeAll(async () => {
  root = await mkdtemp(join(tmpdir(), 'astro-bun-server-'));
  clientDir = join(root, 'dist', 'client');
  await writeFixture();
  await bundleServer(root, ASTRO_MODULES);
  development = await startServer(root, 'development');
  production = await startServer(root, 'production');
});

afterAll(async () => {
  await stopServers();
  await rm(root, { recursive: true, force: true });
});

describe('Server', () => {
  describe('static file', () => {
    describe('request', () => {
      test('passes a traversal path to Astro', async () => {
        const paths = [
          '/..%2f..%2fpackage.json',
          '/%2e%2e%2f%2e%2e%2fpackage.json',
          '/..%2F..%2Fpackage.json',
          '/a%2f..%2f..%2f..%2fpackage.json',
          `/..%2f..%2f..%2f${basename(root)}%2fpackage.json`,
        ];

        for (const path of paths) {
          await expectFileExists(path);
          await expectAstroResponse(await request(path), path);

          const head = await request(path, 'HEAD');
          expect(head.status, path).toBe(404);
          expect(head.headers.get('x-astro-cache'), path).toBe('BYPASS');
        }
      });

      test('keeps a sibling directory with the same name prefix out of reach', async () => {
        const path = '/..%2fclient-foo%2fsecret.txt';

        await expectFileExists(path);
        await expectAstroResponse(await request(path), path);
      });

      test('treats a link to an outside file as missing', async () => {
        const paths = [
          '/outside-link.txt',
          '/outside-directory/secret.txt',
          `/${LISTED_LINK}`,
        ];

        for (const path of paths) {
          await expectFileExists(path);
          await expectAstroResponse(await request(path), path);
        }
      });

      test('falls back to the original when a variant links outside', async () => {
        const originals = [
          ['/listed-variant.txt', MANIFEST_ASSETS['listed-variant.txt']],
          ['/unlisted-variant.txt', UNLISTED_ASSETS['unlisted-variant.txt']],
        ] as const;

        for (const [path, content] of originals) {
          await expectFileExists(`${path}.br`);

          const response = await request(path, 'GET', {
            'Accept-Encoding': 'br',
          });

          expect(response.status, path).toBe(200);
          expect(response.headers.get('Content-Encoding'), path).toBeNull();
          expect(await response.text(), path).toBe(content);
        }
      });

      test('serves a link that stays inside the client directory', async () => {
        const response = await request('/inside-link.txt');

        expect(response.status).toBe(200);
        expect(await response.text()).toBe(
          UNLISTED_ASSETS['unlisted asset.txt'],
        );
      });

      test('keeps the status and headers of a listed file', async () => {
        const names = ['listed asset.txt', 'listed-größe.txt'] as const;

        for (const name of names) {
          for (const method of ['GET', 'HEAD']) {
            const response = await request(
              `/${encodeURIComponent(name)}`,
              method,
            );
            const expected = {
              ...manifestHeaders(name),
              Vary: 'Accept-Encoding',
              'x-astro-cache': 'STATIC',
            };

            expect(response.status, `${method} ${name}`).toBe(200);
            for (const [header, value] of Object.entries(expected)) {
              expect(response.headers.get(header), `${method} ${name}`).toBe(
                value,
              );
            }
            expect(await response.text(), `${method} ${name}`).toBe(
              method === 'GET' ? MANIFEST_ASSETS[name] : '',
            );
          }
        }
      });

      test('passes a deleted file to Astro', async () => {
        const path = `/${DELETED_ASSET}`;
        await expectFileExists(`${path}.br`);

        const plain = await request(path, 'GET', { 'Accept-Encoding': 'br' });
        await expectAstroResponse(plain, 'plain');

        const revalidation = await request(path, 'GET', {
          'Accept-Encoding': 'br',
          'If-None-Match': manifestHeaders(DELETED_ASSET).ETag,
        });
        await expectAstroResponse(revalidation, 'revalidation');
      });

      test('serves a file missing from the manifest', async () => {
        const names = ['unlisted asset.txt', 'unlisted-größe.txt'] as const;

        for (const name of names) {
          const path = `/${encodeURIComponent(name)}`;

          const response = await request(path);
          expect(response.status, name).toBe(200);
          expect(await response.text(), name).toBe(UNLISTED_ASSETS[name]);

          const head = await request(path, 'HEAD');
          expect(head.status, name).toBe(200);
        }

        const compressed = await request(
          `/${encodeURIComponent('unlisted asset.txt')}`,
          'GET',
          { 'Accept-Encoding': 'br' },
        );
        expect(compressed.status).toBe(200);
        expect(compressed.headers.get('Content-Encoding')).toBe('br');
        expect(compressed.headers.get('Vary')).toBe('Accept-Encoding');
        expect(
          brotliDecompressSync(await compressed.arrayBuffer()).toString(),
        ).toBe(UNLISTED_ASSETS['unlisted asset.txt']);
      });
    });

    describe('revalidate', () => {
      test('returns status 304 for a matching tag', async () => {
        const name = 'listed asset.txt';
        const response = await request(`/${encodeURIComponent(name)}`, 'GET', {
          'If-None-Match': manifestHeaders(name).ETag,
        });

        expect(response.status).toBe(304);
      });
    });
  });

  describe('malformed path', () => {
    describe('request', () => {
      test('returns status 400 without details', async () => {
        for (const origin of [development, production]) {
          for (const path of ['/%E0%A4%A', '/a%00b']) {
            for (const method of ['GET', 'POST']) {
              const response = await fetch(`${origin}${path}`, {
                method,
                headers: { 'Accept-Encoding': 'identity' },
              });

              expect(response.status, `${method} ${path}`).toBe(400);
              expect(await response.text(), `${method} ${path}`).toBe(
                'Bad Request',
              );
            }
          }
        }
      });
    });
  });

  describe('compressed file', () => {
    describe('request', () => {
      test('serves the variant of a listed file', async () => {
        const name = 'listed asset.txt';
        const decompressors = {
          br: brotliDecompressSync,
          gzip: gunzipSync,
        };

        for (const [encoding, decompress] of Object.entries(decompressors)) {
          const response = await request(
            `/${encodeURIComponent(name)}`,
            'GET',
            {
              'Accept-Encoding': encoding,
            },
          );

          expect(response.status, encoding).toBe(200);
          expect(response.headers.get('Content-Encoding')).toBe(encoding);
          expect(decompress(await response.arrayBuffer()).toString()).toBe(
            MANIFEST_ASSETS[name],
          );
        }
      });
    });
  });
});
