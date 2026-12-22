import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { findAdapterDir } from '../paths.ts';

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
  describe('find adapter directory', () => {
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
