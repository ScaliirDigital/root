import { describe, expect, test } from 'bun:test';
import { buildImageCacheKey } from '../images.ts';

describe('Cache', () => {
  describe('image key', () => {
    describe('build', () => {
      test('returns the path when no parameters are present', () => {
        const params = new URLSearchParams();
        expect(buildImageCacheKey('/_image', params)).toBe('/_image');
      });

      test('returns the path when no parameter is recognized', () => {
        const params = new URLSearchParams('utm_source=newsletter&fbclid=123');
        expect(buildImageCacheKey('/_image', params)).toBe('/_image');
      });

      test('includes only recognized parameters that are set', () => {
        const params = new URLSearchParams('href=foo.png&w=200&q=80');
        const key = buildImageCacheKey('/_image', params);
        expect(key).toBe('/_image?href=foo.png&q=80&w=200');
      });

      test('drops unrecognized parameters and keeps recognized ones', () => {
        const params = new URLSearchParams(
          'href=foo.png&w=200&utm_source=newsletter&fbclid=123',
        );
        const key = buildImageCacheKey('/_image', params);
        expect(key).toBe('/_image?href=foo.png&w=200');
      });

      test('ignores the order of parameters', () => {
        const a = new URLSearchParams('w=200&href=foo.png&q=80');
        const b = new URLSearchParams('q=80&href=foo.png&w=200');
        expect(buildImageCacheKey('/_image', a)).toBe(
          buildImageCacheKey('/_image', b),
        );
      });

      test('separates different parameter values', () => {
        const a = new URLSearchParams('href=foo.png&w=200');
        const b = new URLSearchParams('href=foo.png&w=400');
        expect(buildImageCacheKey('/_image', a)).not.toBe(
          buildImageCacheKey('/_image', b),
        );
      });

      test('includes every supported parameter', () => {
        const params = new URLSearchParams({
          background: '#fff',
          f: 'webp',
          fit: 'cover',
          h: '100',
          href: 'foo.png',
          position: 'center',
          q: '80',
          w: '200',
        });
        const key = buildImageCacheKey('/_image', params);
        expect(key).toContain('background=%23fff');
        expect(key).toContain('f=webp');
        expect(key).toContain('fit=cover');
        expect(key).toContain('h=100');
        expect(key).toContain('href=foo.png');
        expect(key).toContain('position=center');
        expect(key).toContain('q=80');
        expect(key).toContain('w=200');
      });

      test('keeps a custom path unchanged', () => {
        const params = new URLSearchParams('href=foo.png');
        expect(buildImageCacheKey('/custom-route', params)).toBe(
          '/custom-route?href=foo.png',
        );
      });

      test('keeps parameters with an empty value', () => {
        const params = new URLSearchParams('href=foo.png&w=');
        const key = buildImageCacheKey('/_image', params);
        expect(key).toBe('/_image?href=foo.png&w=');
      });
    });
  });
});
