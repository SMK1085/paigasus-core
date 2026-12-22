// SPDX-License-Identifier: Apache-2.0
//
// The `build` task asserts that the standalone ARTIFACT exists. This test asserts that the SERVER reads
// the configuration of the deployment at runtime. Two boots of the SAME binary with different
// PAIGASUS_ZONES must answer different zone maps on `GET /agents/healthz`, which is public and runs the
// FULL configuration parse. If Next inlines a value, or the standalone trace drops a package, a case
// fails.
//
// Each boot gets a COMPLETE, valid environment, so a failure comes only from what a case changes. A
// failure case asserts the MESSAGE in the server output, not only the status 500: each other
// configuration error also answers 500.
//
// The readiness cases use ONE zone, because createAuthRuntime refuses the memory store for two zones.
// The issuer is on a port that fetch refuses at once. The request follows no redirect, so a proxy that
// sends the probe to the login route fails the case.
import { spawn, type ChildProcess } from 'node:child_process';
import { createServer } from 'node:net';
import { fileURLToPath } from 'node:url';
import { SESSION_COOKIE } from '@paigasus/auth/server';
import { describe, expect, it } from 'vitest';

const SERVER_ENTRY = fileURLToPath(new URL('../.next/standalone/apps/agents-console/server.js', import.meta.url));

const COMPLETE_ENV: Readonly<Record<string, string>> = {
  PAIGASUS_ZONE: 'agents',
  PAIGASUS_OIDC_ISSUER: 'https://idp.example.test',
  PAIGASUS_OIDC_CLIENT_ID: 'console',
  PAIGASUS_OIDC_CLIENT_SECRET: 'console-secret',
  PAIGASUS_PUBLIC_ORIGIN: 'https://console.example.test',
  PAIGASUS_SESSION_STORE: 'memory',
  PAIGASUS_SERVICES: '{"iam":"http://127.0.0.1:9","agents":"http://127.0.0.1:9"}',
  PAIGASUS_IAM_GRPC_URL: 'http://127.0.0.1:9',
  PAIGASUS_AGENTS_GRPC_URL: 'http://127.0.0.1:9',
};

/** Port 1 is on the Fetch "bad port" list, so discovery fails at once with no connect (SMA-656). */
const UNREACHABLE_ISSUER = 'https://127.0.0.1:1';

async function freePort(): Promise<number> {
  return await new Promise((resolve, reject) => {
    const srv = createServer();
    srv.once('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const address = srv.address();
      if (address === null || typeof address === 'string') {
        reject(new Error('could not acquire a port'));
        return;
      }
      const { port } = address;
      srv.close(() => resolve(port));
    });
  });
}

type Answer = { status: number; body: string; headers: Headers; output: string };

type BootOptions = {
  /** Keep the server alive until its output holds this text, for at most 5 s. */
  waitForOutput?: string;
  /** Headers that the request carries. */
  requestHeaders?: Readonly<Record<string, string>>;
  /** Values that replace COMPLETE_ENV entries for this boot. */
  env?: Readonly<Record<string, string>>;
};

// The child is OBSERVED, not merely polled: an early death is reported as a death, both streams are
// drained so a chatty child cannot block, and a deadline still covers a process that starts and
// never listens. `waitForOutput` keeps the server alive until its log contains that text, because
// Next writes a route error to stderr around the time it sends the 500.
async function getWith(path: string, zones: Record<string, string>, options: BootOptions = {}): Promise<Answer> {
  const { waitForOutput } = options;
  const port = await freePort();
  const child: ChildProcess = spawn(process.execPath, [SERVER_ENTRY], {
    env: { ...process.env, ...COMPLETE_ENV, ...options.env, PORT: String(port), HOSTNAME: '127.0.0.1', PAIGASUS_ZONES: JSON.stringify(zones) },
    stdio: 'pipe',
  });

  let output = '';
  const capture = (chunk: Buffer | string): void => {
    output += String(chunk);
  };
  child.stdout?.on('data', capture);
  child.stderr?.on('data', capture);

  let died: string | undefined;
  child.once('error', (err: Error) => {
    died = `the server process failed to start: ${err.message}`;
  });
  child.once('exit', (code, signal) => {
    died = `the server process exited before answering (code ${String(code)}, signal ${String(signal)})`;
  });

  const withOutput = (message: string): Error => new Error(`${message}\n--- server output ---\n${output.trim() === '' ? '(none captured)' : output}`);

  try {
    const deadline = Date.now() + 60_000;
    for (;;) {
      if (died !== undefined) throw withOutput(died);
      if (Date.now() > deadline) throw withOutput('standalone server did not become ready within 60s');
      let answer: { status: number; body: string; headers: Headers } | undefined;
      try {
        // `redirect: 'manual'`: a redirect must reach the assertions, not be followed.
        const res = await fetch(`http://127.0.0.1:${String(port)}${path}`, {
          redirect: 'manual',
          ...(options.requestHeaders === undefined ? {} : { headers: options.requestHeaders }),
          signal: AbortSignal.timeout(5_000),
        });
        // The signal also covers the body read, so the read is inside the `try`: a slow body is retried.
        answer = { status: res.status, body: await res.text(), headers: res.headers };
      } catch {
        // not listening yet, or this attempt hung and timed out
      }
      if (answer !== undefined) {
        const logDeadline = Date.now() + 5_000;
        while (waitForOutput !== undefined && !output.includes(waitForOutput) && Date.now() < logDeadline) {
          await new Promise((r) => setTimeout(r, 100));
        }
        return { ...answer, output };
      }
      await new Promise((r) => setTimeout(r, 250));
    }
  } finally {
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGTERM');
  }
}

describe('the standalone server reads configuration at runtime', () => {
  it('serves different zone maps from the SAME binary', async () => {
    const first = await getWith('/agents/healthz', { agents: '/agents', iam: '/iam' });
    const second = await getWith('/agents/healthz', { agents: '/agents', reports: '/reports' });

    expect(first.status).toBe(200);
    expect(second.status).toBe(200);
    expect(JSON.parse(first.body)).toEqual({ zone: 'agents', zones: { agents: '/agents', iam: '/iam' } });
    expect(JSON.parse(second.body)).toEqual({ zone: 'agents', zones: { agents: '/agents', reports: '/reports' } });
  });

  it('fails loudly, with the mismatch message, when the deployed prefix disagrees with the compiled one', async () => {
    const message = 'Base path mismatch for zone "agents"';
    const result = await getWith('/agents/healthz', { agents: '/admin/agents' }, { waitForOutput: message });
    expect(result.status).toBe(500);
    expect(result.output).toContain(message);
  });
});

describe('GET /agents/readyz on the built server', () => {
  it('answers 503 unready with no redirect, and logs the discovery failure that it started', async () => {
    const result = await getWith('/agents/readyz', { agents: '/agents' }, { env: { PAIGASUS_OIDC_ISSUER: UNREACHABLE_ISSUER }, waitForOutput: '"stage":"readiness"' });
    expect(result.status).toBe(503);
    expect(result.body).toBe('{"status":"unready"}');
    expect(result.headers.get('cache-control')).toBe('no-store');
    expect(result.headers.get('location')).toBeNull();
    const line = result.output.split('\n').find((text) => text.includes('"event":"oidc.discovery_failed"'));
    expect(line, `no oidc.discovery_failed line\n--- server output ---\n${result.output}`).toBeDefined();
    const logged = JSON.parse(line ?? '{}') as { fields?: unknown };
    expect(logged.fields).toEqual({ zone: 'agents', stage: 'readiness', reason: 'network' });
    expect(result.output).not.toContain('readiness.runtime_failed');
  });
});

describe('a protected page on the built server', () => {
  it('sends a request with no cookie to the login route of this zone', async () => {
    const result = await getWith('/agents/overview', { agents: '/agents' });
    expect(result.status).toBe(307);
    expect(new URL(result.headers.get('location') ?? '', 'https://console.example.test').search).toBe('');
    expect(result.headers.getSetCookie().some((line) => line.startsWith('__Host-pgs_rt=%2Fagents%2Foverview;'))).toBe(true);
  });

  it('sends a request with an unknown session cookie to the login route of this zone', async () => {
    const result = await getWith('/agents/overview', { agents: '/agents' }, { requestHeaders: { cookie: `${SESSION_COOKIE}=unknown` } });
    expect(result.status).toBe(307);
    // The path of the login route is the assertion. The returnTo value of a stale cookie is the zone root, not the page.
    const location = new URL(result.headers.get('location') ?? '', 'https://console.example.test');
    expect(location.pathname).toBe('/agents/auth/login');
    expect(location.searchParams.get('returnTo')).toMatch(/^\/agents/);
  });

  it('serves the landing page with a sign-in link and no session', async () => {
    const result = await getWith('/agents', { agents: '/agents' });
    expect(result.status).toBe(200);
    expect(result.body).toContain('href="/agents/overview"');
  });
});
