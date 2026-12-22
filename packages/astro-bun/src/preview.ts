import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import type { CreatePreviewServer } from 'astro';

const preview: CreatePreviewServer = async ({
  serverEntrypoint,
  host,
  port,
}) => {
  const targetHost = host ?? 'localhost';
  const targetPort = port ?? 4321;

  // `astro preview` may run on Node, where the `Bun` global does not exist.
  const proc = spawn('bun', ['run', fileURLToPath(serverEntrypoint)], {
    env: { ...process.env, HOST: targetHost, PORT: String(targetPort) },
    stdio: 'inherit',
  });

  const exited = new Promise<void>((resolve, reject) => {
    proc.once('exit', () => resolve());
    proc.once('error', reject);
  });

  return {
    host: targetHost,
    port: targetPort,
    async stop() {
      proc.kill();
      await exited;
    },
    closed: () => exited,
  };
};

export default preview;
