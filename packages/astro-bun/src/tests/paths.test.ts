import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { decodePathname, findAdapterDir } from '../paths.ts';

let root: string;
let adapterDir: string;

beforeAll(() => {
  root = mkdtempSync(join(tmpdir(), 'astro-bun-paths-'));
  adapterDir = join(root, '.astro-bun-adapter');
  mkdirSync(adapterDir);
  mkdirSync(join(root, 'a/b/c/d/e'), { recursive: true });
});

afterAll(() => {
  rmSync(root, { recursive: true, force: true });
});

describe('Paths', () => {
  describe('adapter directory', () => {
    describe('find', () => {
      test('returns the directory next to the start', () => {
        expect(findAdapterDir(root)).toBe(adapterDir);
      });

      test('walks up to a parent directory', () => {
        expect(findAdapterDir(join(root, 'a/b'))).toBe(adapterDir);
      });

      test('throws beyond the lookup depth', () => {
        expect(() => findAdapterDir(join(root, 'a/b/c/d/e'))).toThrow(
          'Could not find .astro-bun-adapter',
        );
      });
    });
  });

  describe('path', () => {
    describe('decode', () => {
      test('returns the decoded path', () => {
        expect(decodePathname('/caf%C3%A9/a%2Fb')).toBe('/café/a/b');
      });

      test('returns nothing for a path that cannot name a resource', () => {
        for (const pathname of ['/%', '/%FF', '/a%00b']) {
          expect(decodePathname(pathname), pathname).toBeUndefined();
        }
      });
    });
  });
});
