# @scale.digital/astro-bun

A native Bun adapter for Astro 7 — runs SSR, hybrid, and static sites directly on `Bun.serve`.

> **Status: pre-1.0**
>
> This adapter is in active development and is used in production by Scaliir Digital.
>
> Currently validated with Astro 7.5.3 on Bun 1.4.5: prerendered pages, SSR routes, sessions, image optimization and CSP headers.
>
> UI framework integrations may work, but have not been validated with Astro 7 yet.
> Projects on Astro 6 can stay on version 0.1.3.
> The public API may change in minor versions until 1.0.

## Features

- **Bun-native startup path.** Runs directly on Bun via `Bun.serve`.
- **Zero runtime dependencies.** Only adapter code and Astro runtime helpers.
- **Compression.** Build-time Brotli/gzip for static assets.
- **First-class caching.** Persistent Stale-While-Revalidate (SWR) cache with request coalescing for SSR routes.

## Installation

```sh
bun add @scale.digital/astro-bun
```

Requirements:

- Astro `^7.0.0`
- Bun `>=1.4.5`

Astro itself uses Node tooling at build time. Node `>=22.23.4` is required for `astro build`. The runtime is Bun-only.

## Quick start

```ts
// astro.config.ts
import { defineConfig } from 'astro/config';
import bun from '@scale.digital/astro-bun';

export default defineConfig({
  output: 'server',
  adapter: bun(),
});
```

Build and run:

```sh
bun run build
bun run ./dist/server/entry.mjs
```

The server will start on `PORT` (default `4321`) and `HOST` (default `localhost`). Set `HOST=0.0.0.0` to accept connections from other machines.

## Configuration

All options are optional.

| Option | Type | Default | Description |
| --- | --- | --- | --- |
| `cache` | `boolean \| CacheOptions` | `false` | Enable the Stale-While-Revalidate response cache. Pass `true` for defaults, or an object to customize. |
| `compress` | `boolean` | `true` | Generate Brotli and gzip versions of static assets at build time. |
| `staticCacheControl` | `string` | `public, max-age=86400, must-revalidate` | `Cache-Control` header for non-hashed static assets. |
| `trustedProxies` | `string[]` | off | IP addresses and CIDR ranges of the reverse proxies whose forwarded headers count. See [Reverse proxy](#reverse-proxy). |
| `maxRequestBodySize` | `number` | `134217728` (128 MiB) | Largest accepted request body in bytes. See [Request body size](#request-body-size). |
| `idleTimeout` | `number` | `10` | Seconds without traffic until a connection is closed. `0` turns it off. See [Idle timeout](#idle-timeout). |

### Compression

When `compress: true` (the default), the adapter generates `.br` and `.gz` versions of compressible static assets (`.css`, `.js`, `.html`, `.svg`, `.json`, `.xml`, `.txt`, `.mjs`) during `astro build`. At request time, the server reads the `Accept-Encoding` header and serves the matching pre-compressed file when available, falling back to the original.

Set `compress: false` to skip this step if you handle compression elsewhere (e.g. a custom build pipeline) or if the additional build time is a concern.

### Reverse proxy

Behind a reverse proxy, the server sees the address of the proxy and usually `http` as the protocol. Astro then rejects form submissions of your own site, because their origin does not match the request URL. List the addresses of your proxies to use the visitor address, host and protocol that they forward:

```ts
adapter: bun({
  trustedProxies: ['127.0.0.1', '::1', '10.0.0.0/8'],
}),
```

Each entry is an IP address or a CIDR range. An invalid entry stops the build and `astro dev`. An empty list turns the option off. The list is fixed at build time, so rebuild the site after a change.

> **Warning**
>
> List only proxies that you control. Each of them must
>
> - set or overwrite `X-Forwarded-Proto` and `X-Forwarded-Host`, and
> - set `X-Forwarded-For` or append the address of its client.
>
> A proxy that passes these headers on unchanged lets visitors forge their address, the host and the protocol.

The server reads the headers only if the connection comes from a listed address:

| Header | Value used |
| --- | --- |
| `X-Forwarded-For` | The last address that is not a listed proxy, as `clientAddress`. If there is none, or if that value is not a plain IP address, the address of the connection counts. An address with a port is not valid. |
| `X-Forwarded-Proto` | The last value, if it is `http` or `https`. |
| `X-Forwarded-Host` | The last value, if it is a host name or IP address with an optional port. A proxy on a special port must include the port here. |

An invalid or missing value leaves that part of the request as it arrived. Other headers such as `Forwarded`, `X-Real-IP` and `X-Forwarded-Port` are not supported.

With the option on, your site code sees only the accepted value in each of the three headers. Values that were not accepted are removed, and so is `X-Forwarded-Port`. The full `X-Forwarded-For` chain is not available. The `Host` header stays as it arrived.

If you set [`security.allowedDomains`](https://docs.astro.build/en/reference/configuration-reference/#securityalloweddomains) in Astro, a forwarded host or protocol counts only if that setting allows it. Without it, every valid host from a listed proxy counts.

The option has no effect on requests in `astro dev`.

### Request body size

`maxRequestBodySize` is the limit of `Bun.serve` for all routes. Lower it if your site has no uploads. 1 MiB is enough for most forms:

```ts
adapter: bun({
  maxRequestBodySize: 1024 * 1024,
}),
```

The value is a whole number of bytes from `1` to `9007199254740991`. Any other value stops the build and `astro dev`.

Bun answers a larger body with status 413 and closes the connection. The answer has no content, and your error pages do not apply. Two cases differ:

- A chunked body has no known length, so Bun counts it while your site reads it. A route that does not read the body answers as usual.
- Some clients report a broken connection instead of the status, because they are still sending when the connection closes.

Limits of Astro such as `security.actionBodySizeLimit` still apply. The smaller limit wins. To allow larger actions than either limit, raise both.

### Idle timeout

`idleTimeout` is the timeout of `Bun.serve` for all connections. It also covers slow pages: while a page renders, no data is sent. If that takes longer than the timeout, the visitor loses the connection without any response. A streamed response with a long pause between two parts breaks off in the same way.

Raise the value if your site has slow pages:

```ts
adapter: bun({
  idleTimeout: 60,
}),
```

The value is a whole number of seconds from `0` to `255`. Any other value stops the build and `astro dev`.

- Bun closes a connection up to 4 seconds earlier or later than configured. Leave some room above your slowest page.
- A very slow upload, below about 20 KB per second, can also lose its connection, although data still arrives.
- `0` keeps connections open without a limit, so clients can hold them for as long as they like. Use it only behind a reverse proxy with its own timeouts.

Both options are fixed at build time, so rebuild the site after a change. They have no effect on requests in `astro dev`.

### `CacheOptions`

| Option | Type | Default | Description |
| --- | --- | --- | --- |
| `maxByteSize` | `number` | `52428800` (50 MiB) | Maximum size of the entries kept in memory. The least recently used entries are evicted from memory first and stay on disk within `maxDiskByteSize`. |
| `maxDiskByteSize` | `number` | `536870912` (512 MiB) | Maximum size of the cache files on disk. The least recently used entries are deleted first. An entry above the limit is served but not stored. |
| `cacheDir` | `string` | `dist/server/.astro-bun-adapter/cache` | Directory where cache files are stored. |
| `warmOnInit` | `boolean` | `false` | Load stored entries into memory on server start. Otherwise they are read from disk on first request. |

`maxDiskByteSize` counts the size of the files, which are about 3.6 times as large as the responses in them. The default therefore holds roughly 140 MiB of responses.

Each running server needs its own `cacheDir`, because a server counts only its own files.

### Example

```ts
import { defineConfig } from 'astro/config';
import bun from '@scale.digital/astro-bun';

export default defineConfig({
  output: 'server',
  adapter: bun({
    cache: {
      maxByteSize: 500 * 1024 * 1024,
      maxDiskByteSize: 2 * 1024 * 1024 * 1024,
      cacheDir: '/var/cache/astro-bun',
      warmOnInit: true,
    },
    staticCacheControl: 'public, max-age=3600, must-revalidate',
  }),
});
```

## URLs of pages and files

Prerendered pages and static files are found under the URLs that Astro generates for them. The server supports all values of [`trailingSlash`](https://docs.astro.build/en/reference/configuration-reference/#trailingslash), [`build.format`](https://docs.astro.build/en/reference/configuration-reference/#buildformat) and [`base`](https://docs.astro.build/en/reference/configuration-reference/#base). They need no adapter option.

| `trailingSlash` | `/about` | `/about/` |
| --- | --- | --- |
| `ignore` | Returns the page. | Returns the page. |
| `always` | Redirects to `/about/`. | Returns the page. |
| `never` | Returns the page. | Redirects to `/about`. |

- Redirects have status 301, keep the query string and use the `Cache-Control` header of the page or file they lead to.
- With a `base` such as `/docs`, pages and files are found below it. They also stay reachable without it, because some proxies remove the prefix. Redirects always lead to the URL with the `base`. If a path fits both ways, the one below the `base` wins.
- Files such as `/robots.txt` are never redirected.
- An `index.html` in a folder of `public`, such as `public/demo/index.html`, is returned under `/demo/`. `/demo` redirects there for every value of `trailingSlash`, because relative links in the file only work with the slash.
- Any other HTML file in `public`, such as `public/report.html`, is returned under `/report.html` and `/report`, but not under `/report/`.

These settings are fixed at build time, so rebuild the site after a change.

## Custom error pages

Add `src/pages/404.astro` and `src/pages/500.astro` to replace the default responses for unknown paths and failing routes. Both pages can be prerendered or rendered on demand.

Prerendered error pages are read from the client directory. They keep the status of the error and headers such as `Content-Security-Policy`, and are never stored in the cache.

An API endpoint that returns an empty 404 or 500 keeps its own response.

## Caching

The cache is opt-in and applies only to SSR responses that explicitly opt in via `Cache-Control: s-maxage=N`. Static assets are served from disk with their own `Cache-Control` (see `staticCacheControl`).

### How it works

1. A request hits an SSR route.
2. If a cached response exists and is fresh, it is served immediately (`x-astro-cache: HIT`).
3. If a cached response exists but is stale (past `s-maxage`, within `stale-while-revalidate`), the stale response is served (`x-astro-cache: STALE`) and a background revalidation is triggered.
4. If no cached response exists, the route is rendered, stored, and served (`x-astro-cache: MISS`).
5. Concurrent misses for the same key are coalesced — only one render runs.

### Cache key

Each combination of protocol, host, port, path and query string is stored separately. `/blog?page=1` and `/blog?page=2` never share a response, and neither do `https://site.example/blog` and `https://www.site.example/blog`.

- Upper case in the host and an explicit default port do not matter: `Site.example:443` and `site.example` share an entry over `https`.
- Behind a proxy in [`trustedProxies`](#reverse-proxy), the accepted forwarded protocol and host count. Rejected values do not.
- Without `trustedProxies` but with `security.allowedDomains`, the headers `X-Forwarded-Proto`, `X-Forwarded-Host` and `X-Forwarded-Port` count too, because Astro reads them itself. Different spellings of their values are separate entries.
- The order of different parameters does not matter: `?a=1&b=2` and `?b=2&a=1` share an entry.
- The order of repeated parameters matters: `?tag=a&tag=b` and `?tag=b&tag=a` are separate entries.
- Different spellings of a URL are separate entries, for example `?q=a+b` and `?q=a%20b`.
- Every parameter counts, including tracking parameters such as `utm_source`.

The image endpoint is an exception. Only the parameters that change the image count there, and all protocols and hosts share the images of the default endpoint. If you set another `image.endpoint.entrypoint` in Astro, each protocol and host has its own entries.

### Response header: `x-astro-cache`

| Value | Meaning |
| --- | --- |
| `HIT` | Fresh cached response served. |
| `STALE` | Stale cached response served; background revalidation in progress. |
| `MISS` | No cache entry; response was rendered and stored. |
| `BYPASS` | Route opted out of caching (no `s-maxage` directive), or the response is a prerendered error page. |
| `STATIC` | Static asset or prerendered page served from disk, or a redirect to one; cache not applicable. |

### Opting routes into the cache

Set `Cache-Control` in your Astro route or middleware:

```ts
// src/pages/blog/[slug].astro
Astro.response.headers.set(
  'Cache-Control',
  'public, s-maxage=60, stale-while-revalidate=600'
);
```

Routes without `s-maxage` are passed through and tagged `BYPASS`.

A response that sets a cookie is never stored, even with `s-maxage`.

## Cache invalidation

Two functions are exposed for on-demand invalidation:

```ts
import {
  unstable_expireAll,
  unstable_expirePath,
} from '@scale.digital/astro-bun/cache';

// Invalidate a single path for all protocols and hosts, with all query variants
await unstable_expirePath('/blog/my-post');

// Invalidate all pages
await unstable_expireAll();
```

`unstable_expirePath` takes the decoded path without a query, for example `/café`. It covers all protocols, hosts and query variants of the path, but no paths below it: `/blog` does not cover `/blog/my-post`.

`unstable_expireAll` keeps optimized images. To remove them, expire the path of the image endpoint, which is `/_image` by default.

Both functions are safe to call when the cache is disabled — they become no-ops.

Typical use: call `unstable_expirePath` from a webhook after content updates in a CMS.

## Environment variables

| Variable | Default | Description |
| --- | --- | --- |
| `PORT` | `4321` | Port the server listens on. |
| `HOST` | `localhost` | Hostname or IP the server binds to. |

## Acknowledgements

This adapter is based on [`@wyattjoh/astro-bun-adapter`](https://github.com/wyattjoh/astro-bun-adapter) by Wyatt Johnson. It preserves the goal of running Astro on Bun and follows the upstream ISR caching model, including LRU caching, disk persistence, stale-while-revalidate behavior, image-endpoint cache overrides, and build namespacing.

This fork is a Bun-native rewrite with no external runtime dependencies and adds build-time Brotli and gzip compression.

The upstream adapter was itself inspired by [`astro-bun-adapter`](https://github.com/ido-pluto/astro-bun-adapter) by Ido Pluto.

## License

[BSD-3-Clause](./LICENSE). Portions derived from `@wyattjoh/astro-bun-adapter` remain under their original MIT license; see [LICENSE](./LICENSE) for the full text.
