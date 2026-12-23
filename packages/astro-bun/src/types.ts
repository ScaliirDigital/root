/** Build-time configuration passed to the server entrypoint via virtual module. */
export type AdapterOptions = {
  /** Hostname or boolean (`true` = `"0.0.0.0"`, `false` = `"localhost"`). */
  host: string | boolean;
  /** Port the server listens on. */
  port: number;
  /** Absolute `file://` URL to `dist/client/`. */
  client: string;
  /** Absolute `file://` URL to `dist/server/`. */
  server: string;
  /** Relative path to adapter directory within `dist/server/`. */
  adapterDir: string;
  /** Name of the assets directory (default `_astro`). */
  assets: string;
  /** Path prefix of the site without a trailing slash. Empty if it has none. */
  base: string;
  /** Whether the URLs of pages end with a slash. */
  trailingSlash: 'always' | 'never' | 'ignore';
  /** `Cache-Control` header for non-hashed static assets. */
  staticCacheControl: string;
  /** Image endpoint route with leading slash (e.g. `"/_image"`). */
  imageEndpointRoute: string;
  /**
   * Whether the image endpoint can return another image for another host. If
   * not, all hosts share the cached images.
   */
  imagesDependOnHost: boolean;
  /** Cache configuration. `false` disables caching. */
  cache: false | CacheOptions;
  /** Addresses and CIDR ranges of the proxies whose headers count. */
  trustedProxies?: string[];
  /** Largest accepted request body in bytes. The default of Bun if missing. */
  maxRequestBodySize?: number;
  /**
   * Seconds without traffic until a connection is closed. `0` turns it off. The
   * default of Bun if missing.
   */
  idleTimeout?: number;
};

/** Resolved cache configuration. */
export type CacheOptions = {
  /** Limit for the entries in memory, in bytes. */
  maxByteSize: number;
  /** Limit for the total size of all cache files on disk, in bytes. */
  maxDiskByteSize: number;
  cacheDir?: string;
  warmOnInit: boolean;
};

/** A cached SSR response with timing metadata for fresh/stale/expired checks. */
export type CacheEntry = {
  body: Uint8Array<ArrayBuffer>;
  headers: [string, string][];
  status: number;
  cachedAt: number;
  /** `s-maxage` in seconds — defines the fresh window. */
  sMaxAge: number;
  /** `stale-while-revalidate` in seconds — defines the stale window. */
  swr: number;
};

/** Pre-computed response headers for a static file. */
export type ManifestEntry = {
  headers: Record<string, string>;
  /** Relative file path within client dir. */
  filePath: string;
  /**
   * `page` for a page under its route, `errorPage` for a prerendered error page
   * under any path, `folder` for the `index.html` of a folder that is not a page
   * under the path of the folder. Missing for any other file.
   */
  type?: 'page' | 'errorPage' | 'folder';
};

export type StaticManifest = Record<string, ManifestEntry>;

/** Minimal control surface for on-demand cache expiration. */
export type CacheControl = {
  /**
   * Delete a page for all protocols and hosts, with all query variants.
   * `pathname` is a decoded path without a query, for example `/café`.
   */
  expire: (pathname: string) => Promise<void>;
  expireAll: () => Promise<void>;
};

/** Caching request handler with shutdown and on-demand expiration. */
export type CacheServer = {
  (
    request: Request,
    cacheKey: string,
    clientAddress?: string,
  ): Promise<Response>;
  shutdown: () => Promise<void>;
  cache: CacheControl;
};
