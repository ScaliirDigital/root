import { existsSync, realpathSync, statSync } from 'node:fs';
import { dirname, join, sep } from 'node:path';

const ADAPTER_DIR_NAME = '.astro-bun-adapter';
const MAX_LOOKUP_DEPTH = 5;

/**
 * Walk up the directory tree from `start` looking for the adapter
 * artifacts directory (`.astro-bun-adapter`). The directory is written
 * by the build hook and contains the static manifest, build id, and
 * (optionally) the cache index.
 *
 * Throws if not found within `MAX_LOOKUP_DEPTH` parent directories.
 */
export function findAdapterDir(start: string): string {
  let dir = start;
  for (let i = 0; i < MAX_LOOKUP_DEPTH; i++) {
    const candidate = join(dir, ADAPTER_DIR_NAME);
    if (existsSync(candidate)) return candidate;
    const parent = dirname(dir);
    if (parent === dir) break;
    dir = parent;
  }
  throw new Error(`Could not find ${ADAPTER_DIR_NAME} from ${start}`);
}

/**
 * Check that `path` is an existing file whose real location, with all links
 * resolved, is inside the client directory.
 */
export function isServableFile(clientDir: string, path: string): boolean {
  try {
    // Check the unresolved path first: `file.txt/` must not pass as `file.txt`.
    return (
      statSync(path).isFile() &&
      realpathSync(path).startsWith(`${realpathSync(clientDir)}${sep}`)
    );
  } catch {
    return false;
  }
}

/** Decode a URL pathname. Returns `undefined` if it cannot name a resource. */
export function decodePathname(pathname: string): string | undefined {
  try {
    const decoded = decodeURIComponent(pathname);
    return decoded.includes('\0') ? undefined : decoded;
  } catch {
    return undefined;
  }
}
