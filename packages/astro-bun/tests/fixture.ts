import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';

const processes: Bun.Subprocess[] = [];

/**
 * Bundle the server into `dist/server` below `root`. `modules` holds the source
 * of the modules that exist only inside an Astro build, by import name.
 */
export async function bundleServer(
  root: string,
  modules: Record<string, string>,
): Promise<void> {
  const serverDir = join(root, 'dist', 'server');
  await Bun.build({
    entrypoints: [join(import.meta.dir, '..', 'src', 'server.ts')],
    target: 'bun',
    outdir: serverDir,
    naming: 'index.mjs',
    plugins: [
      {
        name: 'astro-stand-in',
        setup(build) {
          for (const [name, contents] of Object.entries(modules)) {
            const filter = new RegExp(`^${name}$`);
            build.onResolve({ filter }, () => ({
              path: name,
              namespace: 'astro-stand-in',
            }));
            build.onLoad({ filter, namespace: 'astro-stand-in' }, () => ({
              contents,
              loader: 'js',
            }));
          }
        },
      },
    ],
  });
  await writeFile(
    join(serverDir, 'start.mjs'),
    "import { server } from './index.mjs';\nprocess.send(server.port);\n",
  );
}

/** Start the bundled server and return its origin. */
export async function startServer(
  root: string,
  nodeEnv: string,
): Promise<string> {
  const { promise, resolve, reject } = Promise.withResolvers<number>();
  const child = Bun.spawn(
    [process.execPath, join(root, 'dist', 'server', 'start.mjs')],
    {
      cwd: root,
      env: {
        ...process.env,
        NODE_ENV: nodeEnv,
        HOST: '127.0.0.1',
        PORT: '0',
      },
      stdout: 'inherit',
      stderr: 'inherit',
      ipc: (port) => resolve(port),
    },
  );
  processes.push(child);
  // Fail at once if the server dies early. No effect once the port has arrived.
  child.exited.then(() =>
    reject(new Error(`The ${nodeEnv} server exited early`)),
  );
  return `http://127.0.0.1:${await promise}`;
}

/** Stop all servers that this test file started. */
export async function stopServers(): Promise<void> {
  for (const child of processes) child.kill();
  await Promise.all(processes.map((child) => child.exited));
}
