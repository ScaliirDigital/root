import { describe, expect, test } from 'bun:test';
import {
  buildForwardedKeySuffix,
  buildPageCacheKey,
  isKeyOfPath,
} from '../pages.ts';

const ORIGIN = 'http://localhost';

function keyOf(path: string): string {
  return buildPageCacheKey(new URL(path, ORIGIN));
}

describe('Cache', () => {
  describe('page key', () => {
    describe('build', () => {
      test('contains the origin, the path and the query', () => {
        expect(keyOf('/blog')).toBe(`${ORIGIN}/blog`);
        expect(keyOf('/blog?page=1')).toBe(`${ORIGIN}/blog?page=1`);
      });

      test('separates protocol, host and port', () => {
        const urls = [
          'http://site.example/blog',
          'https://site.example/blog',
          'https://www.site.example/blog',
          'https://site.example:8443/blog',
          'http://[::1]/blog',
        ];

        expect(urls.map(keyOf)).toEqual(urls);
      });

      test('ignores the spelling of the host', () => {
        const key = 'https://site.example/blog?page=1';

        expect(keyOf('https://Site.EXAMPLE/blog?page=1')).toBe(key);
        expect(keyOf('https://site.example:443/blog?page=1')).toBe(key);
      });

      test('ignores the order of different parameters', () => {
        expect(keyOf('/blog?b=2&a=1&c=3')).toBe(`${ORIGIN}/blog?a=1&b=2&c=3`);
        expect(keyOf('/blog?c=3&b=2&a=1')).toBe(`${ORIGIN}/blog?a=1&b=2&c=3`);
      });

      test('keeps the order of repeated parameters', () => {
        expect(keyOf('/blog?tag=b&page=1&tag=a')).toBe(
          `${ORIGIN}/blog?page=1&tag=b&tag=a`,
        );
        expect(keyOf('/blog?tag=b&%74ag=a')).toBe(
          `${ORIGIN}/blog?tag=b&%74ag=a`,
        );
        expect(keyOf('/blog?%74ag=a&tag=b')).toBe(
          `${ORIGIN}/blog?%74ag=a&tag=b`,
        );
        // Both names decode to `?x`.
        expect(keyOf('/blog??x=1&%3Fx=2')).toBe(`${ORIGIN}/blog??x=1&%3Fx=2`);
        expect(keyOf('/blog?%3Fx=2&?x=1')).toBe(`${ORIGIN}/blog?%3Fx=2&?x=1`);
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
  });

  describe('forwarded key suffix', () => {
    describe('build', () => {
      test('contains only headers that change the URL', () => {
        const headers = new Headers({
          'X-Forwarded-Port': '8443',
          'X-Forwarded-Host': 'site.example/?a#b',
          'X-Forwarded-Proto': 'https',
          'X-Forwarded-For': '203.0.113.9',
          Host: 'other.example',
        });

        expect(buildForwardedKeySuffix(headers)).toBe(
          '#x-forwarded-proto=https&x-forwarded-host=site.example%2F%3Fa%23b&x-forwarded-port=8443',
        );
      });

      test('is empty without these headers', () => {
        const headers = new Headers({ 'X-Forwarded-For': '203.0.113.9' });

        expect(buildForwardedKeySuffix(headers)).toBe('');
      });
    });
  });

  describe('path', () => {
    describe('match', () => {
      test('accepts every host and query variant', () => {
        const keys = [
          'http://localhost/café',
          'https://site.example/caf%C3%A9',
          'https://site.example:8443/caf%C3%A9?page=1&q=a?b',
          'http://[::1]:4321/caf%C3%A9?page=1',
          'http://localhost/caf%C3%A9#x-forwarded-host=site.example',
          'http://localhost/caf%C3%A9?page=1#x-forwarded-host=site.example',
        ];
        for (const key of keys) {
          expect(isKeyOfPath(key, '/café'), key).toBe(true);
        }

        // The key of an image that all hosts share.
        expect(isKeyOfPath('/_image?href=a.png', '/_image')).toBe(true);
      });

      test('rejects other paths', () => {
        const paths = [
          '/blog/post',
          '/blog%3Fpage=2',
          '/blog%FF',
          '//blog',
          '/?/blog',
        ];
        for (const path of paths) {
          expect(isKeyOfPath(`${ORIGIN}${path}`, '/blog'), path).toBe(false);
        }
      });
    });
  });
});
