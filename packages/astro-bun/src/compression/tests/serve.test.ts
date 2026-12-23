import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { mkdir, mkdtemp, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { resolveCompressed } from '../serve.ts';

let tmpDir: string;

beforeEach(async () => {
  tmpDir = await mkdtemp(join(tmpdir(), 'astro-bun-compression-'));
});

afterEach(async () => {
  await rm(tmpDir, { recursive: true, force: true });
});

describe('Compression', () => {
  describe('variant', () => {
    describe('select', () => {
      test('returns Brotli when accepted and available', async () => {
        const filePath = join(tmpDir, 'app.js');
        await writeFile(filePath, 'original');
        await writeFile(`${filePath}.br`, 'compressed');

        const result = resolveCompressed(tmpDir, filePath, 'br, gzip, deflate');

        expect(result.encoding).toBe('br');
        expect(result.path).toBe(`${filePath}.br`);
      });

      test('returns gzip when only gzip is accepted and available', async () => {
        const filePath = join(tmpDir, 'app.js');
        await writeFile(filePath, 'original');
        await writeFile(`${filePath}.gz`, 'compressed');

        const result = resolveCompressed(tmpDir, filePath, 'gzip, deflate');

        expect(result.encoding).toBe('gzip');
        expect(result.path).toBe(`${filePath}.gz`);
      });

      test('prefers Brotli over gzip', async () => {
        const filePath = join(tmpDir, 'app.js');
        await writeFile(filePath, 'original');
        await writeFile(`${filePath}.br`, 'br-compressed');
        await writeFile(`${filePath}.gz`, 'gz-compressed');

        const result = resolveCompressed(tmpDir, filePath, 'br, gzip');

        expect(result.encoding).toBe('br');
        expect(result.path).toBe(`${filePath}.br`);
      });

      test('falls back to gzip when Brotli is unavailable', async () => {
        const filePath = join(tmpDir, 'app.js');
        await writeFile(filePath, 'original');
        await writeFile(`${filePath}.gz`, 'compressed');

        const result = resolveCompressed(tmpDir, filePath, 'br, gzip');

        expect(result.encoding).toBe('gzip');
        expect(result.path).toBe(`${filePath}.gz`);
      });

      test('returns the original when Brotli is unavailable', async () => {
        const filePath = join(tmpDir, 'app.js');
        await writeFile(filePath, 'original');

        const result = resolveCompressed(tmpDir, filePath, 'br');

        expect(result.encoding).toBeNull();
        expect(result.path).toBe(filePath);
      });

      test('returns the original when gzip is unavailable', async () => {
        const filePath = join(tmpDir, 'app.js');
        await writeFile(filePath, 'original');

        const result = resolveCompressed(tmpDir, filePath, 'gzip');

        expect(result.encoding).toBeNull();
        expect(result.path).toBe(filePath);
      });

      test('returns the original when no variant is accepted', async () => {
        const filePath = join(tmpDir, 'app.js');
        await writeFile(filePath, 'original');
        await writeFile(`${filePath}.br`, 'compressed');
        await writeFile(`${filePath}.gz`, 'compressed');

        const result = resolveCompressed(tmpDir, filePath, 'identity');

        expect(result.encoding).toBeNull();
        expect(result.path).toBe(filePath);
      });

      test('returns the original for an empty accept header', async () => {
        const filePath = join(tmpDir, 'app.js');
        await writeFile(filePath, 'original');
        await writeFile(`${filePath}.br`, 'compressed');

        const result = resolveCompressed(tmpDir, filePath, '');

        expect(result.encoding).toBeNull();
        expect(result.path).toBe(filePath);
      });

      test('ignores an available Brotli variant when only gzip is accepted', async () => {
        const filePath = join(tmpDir, 'app.js');
        await writeFile(filePath, 'original');
        await writeFile(`${filePath}.br`, 'br-compressed');
        await writeFile(`${filePath}.gz`, 'gz-compressed');

        const result = resolveCompressed(tmpDir, filePath, 'gzip');

        expect(result.encoding).toBe('gzip');
        expect(result.path).toBe(`${filePath}.gz`);
      });

      test('skips a variant that links outside the client directory', async () => {
        const clientDir = join(tmpDir, 'client');
        const siblingDir = join(tmpDir, 'client-foo');
        await mkdir(clientDir);
        await mkdir(siblingDir);

        const secretPath = join(siblingDir, 'secret.txt');
        await writeFile(secretPath, 'secret');

        const filePath = join(clientDir, 'app.js');
        await writeFile(filePath, 'original');
        await symlink(secretPath, `${filePath}.br`);
        await writeFile(`${filePath}.gz`, 'compressed');

        const result = resolveCompressed(clientDir, filePath, 'br, gzip');

        expect(result.encoding).toBe('gzip');
        expect(result.path).toBe(`${filePath}.gz`);
      });
    });
  });
});
