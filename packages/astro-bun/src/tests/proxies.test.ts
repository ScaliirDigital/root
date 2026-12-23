import { describe, expect, test } from 'bun:test';
import { applyForwardedHeaders, createProxyMatcher } from '../proxies.ts';

const PROXY = '10.0.0.1';
const CONNECTION_URL = 'http://internal:4321/path?a=1';
const FORWARDED = {
  'X-Forwarded-For': '203.0.113.9',
  'X-Forwarded-Proto': 'https',
  'X-Forwarded-Host': 'site.example',
};

const isTrustedProxy = createProxyMatcher(['10.0.0.0/8', '::1']);

/** Apply headers as if they arrived from `address`. */
function apply(
  headers: Record<string, string>,
  {
    address = PROXY,
    isAllowedHost = (_host: string, _protocol: string): boolean => true,
  } = {},
) {
  return applyForwardedHeaders(new Request(CONNECTION_URL, { headers }), {
    address,
    isTrustedProxy,
    isAllowedHost,
  });
}

/** The forwarded headers that the site still sees. */
function forwardedHeaders(request: Request): Record<string, string> {
  return Object.fromEntries(
    [...request.headers].filter(([name]) => name.startsWith('x-forwarded-')),
  );
}

describe('Proxies', () => {
  describe('address', () => {
    describe('match', () => {
      test('matches single addresses and ranges', () => {
        const matches = createProxyMatcher([
          '127.0.0.1',
          '10.0.0.0/8',
          '::1',
          'fd00::/8',
        ]);

        for (const address of ['127.0.0.1', '10.255.0.1', '::1', 'fd12::1']) {
          expect(matches(address), address).toBe(true);
        }
        for (const address of ['127.0.0.2', '11.0.0.1', '::2', 'fe80::1', '']) {
          expect(matches(address), address).toBe(false);
        }
      });

      test('matches an IPv4 address in IPv6 form', () => {
        const matches = createProxyMatcher(['127.0.0.1']);

        expect(matches('::ffff:127.0.0.1')).toBe(true);
        expect(matches('::ffff:7f00:1')).toBe(true);
        expect(matches('::ffff:127.0.0.2')).toBe(false);
      });

      test('throws for an invalid entry', () => {
        const entries = [
          '',
          'localhost',
          '10.0.0.0/33',
          '::/129',
          '10.0.0.0/',
          '10.0.0.0/8/8',
          '10.0.0',
          'fe80::1%eth0',
          ' 127.0.0.1',
        ];

        for (const entry of entries) {
          expect(() => createProxyMatcher(['127.0.0.1', entry]), entry).toThrow(
            `Invalid entry ${JSON.stringify(entry)} in the astro-bun option "trustedProxies"`,
          );
        }
      });
    });
  });

  describe('visitor address', () => {
    describe('read', () => {
      test('returns the nearest address that is not listed', () => {
        const cases = [
          ['203.0.113.9', '203.0.113.9'],
          ['192.0.2.66, 203.0.113.9, 10.0.0.2', '203.0.113.9'],
          ['junk,2001:db8::9,::1', '2001:db8::9'],
        ] as const;

        for (const [value, expected] of cases) {
          const { clientAddress } = apply({ 'X-Forwarded-For': value });

          expect(clientAddress, value).toBe(expected);
        }
      });

      test('keeps the connection address without a valid visitor', () => {
        const values = [
          '',
          ',',
          '10.0.0.2, 10.0.0.3',
          '203.0.113.9, junk',
          '203.0.113.9:1234',
        ];

        for (const value of values) {
          const { request, clientAddress } = apply({
            'X-Forwarded-For': value,
          });

          expect(clientAddress, value).toBe(PROXY);
          expect(request.headers.has('X-Forwarded-For'), value).toBe(false);
        }
      });
    });
  });

  describe('forwarded origin', () => {
    describe('read', () => {
      test('applies the last value', () => {
        const { request } = apply({
          'X-Forwarded-Proto': 'http, HTTPS',
          'X-Forwarded-Host': 'evil.example, Site.Example',
        });

        expect(request.url).toBe('https://site.example/path?a=1');
      });

      test('accepts a host with a port and an IPv6 address', () => {
        const cases = [
          ['site.example:8443', 'site.example:8443'],
          ['[2001:db8::1]', '[2001:db8::1]'],
          ['[::1]:8443', '[::1]:8443'],
          ['[2001:db8:0:0:0:0:0:1]:8443', '[2001:db8::1]:8443'],
          ['[::FFFF:192.0.2.1]', '[::ffff:c000:201]'],
        ] as const;

        for (const [host, expected] of cases) {
          const { request } = apply({ ...FORWARDED, 'X-Forwarded-Host': host });

          expect(request.url, host).toBe(`https://${expected}/path?a=1`);
        }
      });

      test('ignores an invalid value on its own', () => {
        const hosts = [
          '',
          'site.example,',
          'user@site.example',
          'site.example/path',
          'site example',
          'site.example:99999',
          '0x7f.1',
          '[::1]/path',
          '[1::2::3]',
        ];
        const protocols = ['', 'ftp', 'https:', 'https,'];

        for (const host of hosts) {
          const { request } = apply({ ...FORWARDED, 'X-Forwarded-Host': host });

          expect(request.url, host).toBe('https://internal:4321/path?a=1');
        }
        for (const protocol of protocols) {
          const { request } = apply({
            ...FORWARDED,
            'X-Forwarded-Proto': protocol,
          });

          expect(request.url, protocol).toBe('http://site.example/path?a=1');
        }
      });

      test('applies only what the security settings allow', () => {
        const cases = [
          [['https://site.example'], 'https://site.example/path?a=1'],
          [['http://site.example'], 'http://site.example/path?a=1'],
          // The host is rejected, but its protocol fits the current host.
          [['https://internal:4321'], 'https://internal:4321/path?a=1'],
          [['https://other.example'], CONNECTION_URL],
        ] as const;

        for (const [allowed, expected] of cases) {
          const { request } = apply(FORWARDED, {
            isAllowedHost: (host, protocol) =>
              allowed.some((origin) => origin === `${protocol}://${host}`),
          });

          expect(request.url, allowed[0]).toBe(expected);
        }
      });
    });
  });

  describe('request', () => {
    describe('forward', () => {
      test('keeps method, body, other headers and abort signal', async () => {
        const controller = new AbortController();
        const incoming = new Request(CONNECTION_URL, {
          method: 'POST',
          body: 'name=value',
          headers: { ...FORWARDED, Host: 'internal:4321', 'X-Other': 'kept' },
          signal: controller.signal,
        });

        const { request } = applyForwardedHeaders(incoming, {
          address: PROXY,
          isTrustedProxy,
          isAllowedHost: () => true,
        });

        expect(request.method).toBe('POST');
        expect(request.headers.get('Host')).toBe('internal:4321');
        expect(request.headers.get('X-Other')).toBe('kept');
        expect(await request.text()).toBe('name=value');
        expect(request.signal.aborted).toBe(false);
        controller.abort();
        expect(request.signal.aborted).toBe(true);
      });

      test('passes on only accepted values', () => {
        const headers = {
          'X-Forwarded-For': '192.0.2.66, 203.0.113.9, 10.0.0.2',
          'X-Forwarded-Proto': 'http, https',
          'X-Forwarded-Host': 'evil.example, site.example',
          'X-Forwarded-Port': '8443',
        };

        const listed = apply(headers);
        expect(forwardedHeaders(listed.request)).toEqual({
          'x-forwarded-for': '203.0.113.9',
          'x-forwarded-proto': 'https',
          'x-forwarded-host': 'site.example',
        });

        const unlisted = apply(headers, { address: '192.0.2.1' });
        expect(forwardedHeaders(unlisted.request)).toEqual({});
        expect(unlisted.request.url).toBe(CONNECTION_URL);
        expect(unlisted.clientAddress).toBe('192.0.2.1');

        // A default parameter would replace `undefined`, so call it directly.
        const unknown = applyForwardedHeaders(
          new Request(CONNECTION_URL, { headers }),
          { address: undefined, isTrustedProxy, isAllowedHost: () => true },
        );
        expect(forwardedHeaders(unknown.request)).toEqual({});
        expect(unknown.request.url).toBe(CONNECTION_URL);
        expect(unknown.clientAddress).toBeUndefined();
      });
    });
  });
});
