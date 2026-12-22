import { describe, expect, test } from 'bun:test';
import { buildPageCacheKey, isKeyOfPath } from '../pages.ts';

function keyOf(path: string): string {
  return buildPageCacheKey(new URL(path, 'http://localhost'));
}

describe('Cache', () => {
  describe('build page key', () => {
    test('contains the path and the query', () => {
      expect(keyOf('/blog')).toBe('/blog');
      expect(keyOf('/blog?page=1')).toBe('/blog?page=1');
    });

    test('ignores the order of different parameters', () => {
      expect(keyOf('/blog?b=2&a=1&c=3')).toBe('/blog?a=1&b=2&c=3');
      expect(keyOf('/blog?c=3&b=2&a=1')).toBe('/blog?a=1&b=2&c=3');
    });

    test('keeps the order of repeated parameters', () => {
      expect(keyOf('/blog?tag=b&page=1&tag=a')).toBe(
        '/blog?page=1&tag=b&tag=a',
      );
      expect(keyOf('/blog?tag=b&%74ag=a')).toBe('/blog?tag=b&%74ag=a');
      expect(keyOf('/blog?%74ag=a&tag=b')).toBe('/blog?%74ag=a&tag=b');
      // Both names decode to `?x`.
      expect(keyOf('/blog??x=1&%3Fx=2')).toBe('/blog??x=1&%3Fx=2');
      expect(keyOf('/blog?%3Fx=2&?x=1')).toBe('/blog?%3Fx=2&?x=1');
    });

    test('separates different spellings', () => {
      const pairs = [
        ['/blog%3Fpage=2', '/blog?page=2'],
        ['/a%2Fb', '/a/b'],
        ['/blog?a=%FF', '/blog?a=%FE'],
      ] as const;

      for (const [first, second] of pairs) {
        expect(keyOf(first), first).not.toBe(keyOf(second));
      }
    });
  });

  describe('match path', () => {
    test('accepts every query variant', () => {
      for (const key of ['/café', '/caf%C3%A9', '/caf%C3%A9?page=1&q=a?b']) {
        expect(isKeyOfPath(key, '/café'), key).toBe(true);
      }
    });

    test('rejects other paths', () => {
      for (const key of ['/blog/post', '/blog%3Fpage=2', '/blog%FF']) {
        expect(isKeyOfPath(key, '/blog'), key).toBe(false);
      }
    });
  });
});
