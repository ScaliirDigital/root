import { isServableFile } from '../paths.ts';

/**
 * Pick the most preferred pre-compressed variant available on disk.
 *
 * Callers must check `filePath` with `isServableFile` first. Variants that
 * link outside the client directory are skipped.
 *
 * Returns the path to the best matching file (`.br`, `.gz`, or original)
 * and the encoding to set on the `Content-Encoding` response header.
 */
export function resolveCompressed(
  clientDir: string,
  filePath: string,
  acceptEncoding: string,
): { path: string; encoding: string | null } {
  if (acceptEncoding.includes('br')) {
    const br = `${filePath}.br`;
    if (isServableFile(clientDir, br)) return { path: br, encoding: 'br' };
  }
  if (acceptEncoding.includes('gzip')) {
    const gz = `${filePath}.gz`;
    if (isServableFile(clientDir, gz)) return { path: gz, encoding: 'gzip' };
  }
  return { path: filePath, encoding: null };
}
