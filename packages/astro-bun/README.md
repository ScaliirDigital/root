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

- Astro `^7.5.3`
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

### Compression

When `compress: true` (the default), the adapter generates `.br` and `.gz` versions of compressible static assets (`.css`, `.js`, `.html`, `.svg`, `.json`, `.xml`, `.txt`, `.mjs`) during `astro build`. At request time, the server reads the `Accept-Encoding` header and serves the matching pre-compressed file when available, falling back to the original.

Set `compress: false` to skip this step if you handle compression elsewhere (e.g. a custom build pipeline) or if the additional build time is a concern.

### `CacheOptions`

| Option | Type | Default | Description |
| --- | --- | --- | --- |
| `maxByteSize` | `number` | `52428800` (50 MiB) | Maximum size of the entries kept in memory. The oldest entries are evicted from memory first and stay on disk. |
| `cacheDir` | `string` | `dist/server/.astro-bun-adapter/cache` | Directory where cache files are stored. |
| `warmOnInit` | `boolean` | `false` | Load stored entries into memory on server start. Otherwise they are read from disk on first request. |

### Example

```ts
import { defineConfig } from 'astro/config';
import bun from '@scale.digital/astro-bun';

export default defineConfig({
  output: 'server',
  adapter: bun({
    cache: {
      maxByteSize: 500 * 1024 * 1024,
      cacheDir: '/var/cache/astro-bun',
      warmOnInit: true,
    },
    staticCacheControl: 'public, max-age=3600, must-revalidate',
  }),
});
```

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
5. Concurrent misses for the same path are coalesced — only one render runs.

### Response header: `x-astro-cache`

| Value | Meaning |
| --- | --- |
| `HIT` | Fresh cached response served. |
| `STALE` | Stale cached response served; background revalidation in progress. |
| `MISS` | No cache entry; response was rendered and stored. |
| `BYPASS` | Route opted out of caching (no `s-maxage` directive), or the response is a prerendered error page. |
| `STATIC` | Static asset served from disk; cache not applicable. |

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

## Cache invalidation

Two functions are exposed for on-demand invalidation:

```ts
import {
  unstable_expireAll,
  unstable_expirePath,
} from '@scale.digital/astro-bun/cache';

// Invalidate a single path
await unstable_expirePath('/blog/my-post');

// Invalidate the entire cache
await unstable_expireAll();
```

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
