// SPDX-License-Identifier: Apache-2.0
//
// The REAL paigasus-iam child of the usage-gateway project (SMA-1159). It is built from the commit
// under test by `paigasus-iam-rs:e2e-bin`, configured only through IAM_* variables, and started from
// a directory that holds no iam.toml. It migrates its own database at boot.
import { spawn, type ChildProcess } from 'node:child_process';
import { once } from 'node:events';
import { existsSync } from 'node:fs';
import path from 'node:path';
import { assertDefaultCargoTargetDir } from './gateway-env';
import { freePort, stop, waitForHealth } from './harness';
import { REPO_ROOT } from './paths';

export const IAM_BIN = path.join(REPO_ROOT, 'rs', 'target', 'debug', 'paigasus-iam');
const MAX_START_ATTEMPTS = 3;
const READY_TIMEOUT_MS = 90_000;

export type IamProcess = { readonly httpUrl: string; readonly grpcUrl: string; output(): string; close(): Promise<void> };

/** The parent's env with no IAM_* variable, no RUST_LOG and no proxy, plus `values`. */
function iamEnv(values: Readonly<Record<string, string>>): Record<string, string> {
  const env: Record<string, string> = {};
  for (const [key, value] of Object.entries(process.env)) {
    if (value === undefined || key.startsWith('IAM_') || key === 'RUST_LOG' || key === 'NODE_ENV' || /_proxy$/i.test(key)) continue;
    env[key] = value;
  }
  return { ...env, ...values };
}

async function waitForReady(httpUrl: string, output: () => string): Promise<void> {
  const deadline = Date.now() + READY_TIMEOUT_MS;
  while (Date.now() < deadline) {
    const ready = await fetch(`${httpUrl}/readyz`, { signal: AbortSignal.timeout(2_000) }).then(
      (response) => response.ok,
      () => false,
    );
    if (ready) return;
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
  throw new Error(`paigasus-iam was not ready after ${String(READY_TIMEOUT_MS)} ms\n${output()}`);
}

export async function startIam(values: Readonly<Record<string, string>>): Promise<IamProcess> {
  assertDefaultCargoTargetDir();
  if (!existsSync(IAM_BIN)) throw new Error(`${IAM_BIN} does not exist. Run \`moon run paigasus-iam-rs:e2e-bin\` (gateway-console-ts:test-e2e depends on it).`);
  const cwd = path.dirname(IAM_BIN);
  if (existsSync(path.join(cwd, 'iam.toml'))) throw new Error(`${cwd} holds an iam.toml; the e2e IAM must be configured only through IAM_* variables`);
  const failures: string[] = [];
  for (let attempt = 1; attempt <= MAX_START_ATTEMPTS; attempt += 1) {
    const [httpPort, grpcPort] = [await freePort(), await freePort()];
    let output = '';
    const env = iamEnv({ IAM_HTTP_ADDR: `127.0.0.1:${String(httpPort)}`, IAM_GRPC_ADDR: `127.0.0.1:${String(grpcPort)}`, ...values });
    // The double cast is the one of gateway-process.ts: a Rust binary needs no NODE_ENV.
    const child: ChildProcess = spawn(IAM_BIN, [], { cwd, stdio: ['ignore', 'pipe', 'pipe'], env: env as unknown as NodeJS.ProcessEnv });
    const spawnError: Promise<never> = once(child, 'error').then(([error]) => {
      throw new Error(`failed to spawn ${IAM_BIN}: ${(error as Error).message}`, { cause: error });
    });
    child.stdout?.on('data', (chunk: Buffer) => {
      output += chunk.toString('utf8');
    });
    child.stderr?.on('data', (chunk: Buffer) => {
      output += chunk.toString('utf8');
    });
    const httpUrl = `http://127.0.0.1:${String(httpPort)}`;
    let state: 'ready' | 'exited';
    try {
      state = await Promise.race([waitForHealth(`${httpUrl}/healthz`, child, () => output, 'paigasus-iam'), spawnError]);
      // /readyz answers 503 while IAM migrates its database, so waitForHealth cannot use it.
      if (state === 'ready') await waitForReady(httpUrl, () => output);
    } catch (error) {
      await stop(child);
      throw error;
    }
    if (state === 'ready') return { httpUrl, grpcUrl: `http://127.0.0.1:${String(grpcPort)}`, output: () => output, close: () => stop(child) };
    failures.push(`attempt ${String(attempt)}: IAM exited before it answered\n${output}`);
    await stop(child);
  }
  throw new Error(`paigasus-iam failed to start after ${String(MAX_START_ATTEMPTS)} attempts:\n${failures.join('\n')}`);
}
