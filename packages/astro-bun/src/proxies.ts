import { BlockList, isIP } from 'node:net';

/** Whether an address belongs to a listed proxy. */
export type IsTrustedProxy = (address: string) => boolean;

/** Whether the security settings of Astro allow this host and protocol. */
type IsAllowedHost = (host: string, protocol: string) => boolean;

type Connection = {
  /** Address of the direct peer. Unknown once the client has disconnected. */
  address: string | undefined;
  isTrustedProxy: IsTrustedProxy;
  isAllowedHost: IsAllowedHost;
};

function ipFamily(address: string): 'ipv4' | 'ipv6' | undefined {
  const version = isIP(address);
  if (version === 0) return undefined;
  return version === 4 ? 'ipv4' : 'ipv6';
}

/**
 * Read the addresses and CIDR ranges of the `trustedProxies` option. Throws for
 * an entry that is neither.
 */
export function createProxyMatcher(entries: string[]): IsTrustedProxy {
  const proxies = new BlockList();
  for (const entry of entries) {
    const [, address = '', prefix] =
      /^([^/%]+)(?:\/(\d{1,3}))?$/.exec(entry) ?? [];
    const family = ipFamily(address);
    const maxPrefix = family === 'ipv4' ? 32 : 128;
    if (!family || Number(prefix ?? 0) > maxPrefix) {
      throw new Error(
        `Invalid entry ${JSON.stringify(entry)} in the astro-bun option "trustedProxies". Use an IP address or a CIDR range, for example "127.0.0.1" or "10.0.0.0/8".`,
      );
    }
    proxies.addSubnet(address, Number(prefix ?? maxPrefix), family);
  }

  return (address) => {
    const family = ipFamily(address);
    return family !== undefined && proxies.check(address, family);
  };
}

/** Split a header into its values, from the first proxy to the direct one. */
function headerValues(headers: Headers, name: string): string[] {
  return (headers.get(name) ?? '').split(',').map((value) => value.trim());
}

/** The nearest address that is not a listed proxy, if it is a valid address. */
function readVisitorAddress(
  headers: Headers,
  isTrustedProxy: IsTrustedProxy,
): string | undefined {
  const nearest = headerValues(headers, 'x-forwarded-for').findLast(
    (address) => !isTrustedProxy(address),
  );
  return nearest && ipFamily(nearest) ? nearest : undefined;
}

function readProtocol(headers: Headers): string | undefined {
  const protocol = headerValues(headers, 'x-forwarded-proto')
    .at(-1)
    ?.toLowerCase();
  return protocol === 'http' || protocol === 'https' ? protocol : undefined;
}

/** Read a host name or IP address with an optional port, and nothing else. */
function readHost(headers: Headers): string | undefined {
  const host = headerValues(headers, 'x-forwarded-host').at(-1)?.toLowerCase();
  const hostname = host?.replace(/:\d{1,5}$/, '') ?? '';
  const url = URL.parse(`http://${host}`);
  // The parser rejects an invalid IPv6 address, but shortens a valid one.
  if (url && /^\[[\da-f:.]+\]$/.test(hostname)) return host;
  // The parser changes or drops everything that is not part of a plain host.
  return url?.hostname === hostname ? host : undefined;
}

function setOrDelete(
  headers: Headers,
  name: string,
  value: string | undefined,
): void {
  if (value === undefined) headers.delete(name);
  else headers.set(name, value);
}

/**
 * Apply the forwarded headers of a listed proxy to the request URL and the
 * visitor address.
 *
 * Astro reads the same headers with other rules: from any sender, and the first
 * value instead of the last. The returned request therefore carries only the
 * values that were accepted here.
 */
export function applyForwardedHeaders(
  incoming: Request,
  { address, isTrustedProxy, isAllowedHost }: Connection,
): { request: Request; clientAddress: string | undefined } {
  const trusted = address !== undefined && isTrustedProxy(address);
  const url = new URL(incoming.url);
  const connectionProtocol = url.protocol.slice(0, -1);
  const visitor = trusted
    ? readVisitorAddress(incoming.headers, isTrustedProxy)
    : undefined;
  const forwardedProtocol = trusted
    ? readProtocol(incoming.headers)
    : undefined;
  const forwardedHost = trusted ? readHost(incoming.headers) : undefined;

  // The same order as in Astro: a rejected host does not discard the protocol.
  const accepted = [forwardedHost, url.host]
    .flatMap((host) =>
      [forwardedProtocol, connectionProtocol].map((protocol) => ({
        host,
        protocol,
      })),
    )
    .find(
      ({ host, protocol }) => host && protocol && isAllowedHost(host, protocol),
    );
  const host = accepted?.host === forwardedHost ? forwardedHost : undefined;
  const protocol =
    accepted?.protocol === forwardedProtocol ? forwardedProtocol : undefined;

  if (protocol) url.protocol = protocol;
  if (host) {
    // Setting a host without a port would keep the port of the connection.
    url.port = '';
    url.host = host;
  }

  const request = new Request(url.href, incoming);
  setOrDelete(request.headers, 'x-forwarded-for', visitor);
  setOrDelete(request.headers, 'x-forwarded-proto', protocol);
  setOrDelete(request.headers, 'x-forwarded-host', host);
  // Not supported, but Astro would apply it.
  request.headers.delete('x-forwarded-port');
  return { request, clientAddress: visitor ?? address };
}
