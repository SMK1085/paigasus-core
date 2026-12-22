// SPDX-License-Identifier: Apache-2.0
//
// AC 3's runtime half (spec § 9.5). The build asserts the standalone ARTIFACT exists; this asserts
// the SERVER reads deployment configuration at runtime. Two boots of the SAME binary with different
// PAIGASUS_ZONES must answer different zone maps on `GET /gateway/healthz`, which is public and runs
// the FULL configuration parse. If Next had inlined a value, or the standalone trace had dropped a
// package, both boots would agree — and every unit test in this repo would still pass.
//
// Each boot gets a COMPLETE, valid environment, so a failure can only come from what a case
// changes. The mismatch case asserts the mismatch MESSAGE in the server output, not only a 500: a
// missing unrelated variable also answers 500, and must not pass it.
//
// SMA-705 T15. One more boot proves that the BUILT app serves `GET /gateway/readyz`. It uses ONE
// zone, because createAuthRuntime refuses the memory store for two zones. Its issuer is on a port
// that fetch refuses at once. The request does not follow a redirect, so a proxy that sends the
// probe to the login route fails the row.
import { spawn, type ChildProcess } from 'node:child_process';
import { createServer } from 'node:net';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { SESSION_COOKIE } from '@paigasus/auth/server';

const SERVER_ENTRY = fileURLToPath(new URL('../.next/standalone/apps/gateway-console/server.js', import.meta.url));

const COMPLETE_ENV: Readonly<Record<string, string>> = {
  PAIGASUS_ZONE: 'gateway',
  PAIGASUS_OIDC_ISSUER: 'https://idp.example.test',
  PAIGASUS_OIDC_CLIENT_ID: 'console',
  PAIGASUS_OIDC_CLIENT_SECRET: 'console-secret',
  PAIGASUS_PUBLIC_ORIGIN: 'https://console.example.test',
  PAIGASUS_SESSION_STORE: 'memory',
  PAIGASUS_SERVICES: '{"iam":"http://127.0.0.1:9","gateway":"http://127.0.0.1:9"}',
  PAIGASUS_IAM_GRPC_URL: 'http://127.0.0.1:9',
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

/** The raw value of one Set-Cookie header, by cookie name, or null. */
function setCookieValue(headers: Headers, name: string): string | null {
  for (const line of headers.getSetCookie()) {
    const pair = line.split(';')[0] ?? '';
    if (pair.startsWith(`${name}=`)) return pair.slice(name.length + 1);
  }
  return null;
}

type Answer = { status: number; body: string; headers: Headers; output: string };

type BootOptions = {
  /** Keep the server alive until its output holds this text, for at most 5 s. */
  waitForOutput?: string;
  /** Values that replace COMPLETE_ENV entries for this boot. */
  env?: Readonly<Record<string, string>>;
  /** Request headers to send, for example a session cookie. */
  requestHeaders?: Readonly<Record<string, string>>;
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
        // `redirect: 'manual'`: a redirect must reach the assertions, not be followed (SMA-705 T15).
        const res = await fetch(`http://127.0.0.1:${String(port)}${path}`, { redirect: 'manual', headers: { ...options.requestHeaders }, signal: AbortSignal.timeout(5_000) });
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
    const first = await getWith('/gateway/healthz', { gateway: '/gateway', iam: '/iam' });
    const second = await getWith('/gateway/healthz', { gateway: '/gateway', reports: '/reports' });

    expect(first.status).toBe(200);
    expect(second.status).toBe(200);
    expect(JSON.parse(first.body)).toEqual({ zone: 'gateway', zones: { gateway: '/gateway', iam: '/iam' } });
    expect(JSON.parse(second.body)).toEqual({ zone: 'gateway', zones: { gateway: '/gateway', reports: '/reports' } });
  });

  it('fails loudly, with the mismatch message, when the deployed prefix disagrees with the compiled one', async () => {
    const message = 'Base path mismatch for zone "gateway"';
    const result = await getWith('/gateway/healthz', { gateway: '/admin/gateway' }, { waitForOutput: message });
    expect(result.status).toBe(500);
    expect(result.output).toContain(message);
  });
});

describe('GET /gateway/readyz on the built server (SMA-705 T15)', () => {
  it('answers 503 unready with no redirect, and logs the discovery failure that it started', async () => {
    const result = await getWith('/gateway/readyz', { gateway: '/gateway' }, { env: { PAIGASUS_OIDC_ISSUER: UNREACHABLE_ISSUER }, waitForOutput: '"stage":"readiness"' });
    expect(result.status).toBe(503);
    expect(result.body).toBe('{"status":"unready"}');
    expect(result.headers.get('cache-control')).toBe('no-store');
    expect(result.headers.get('location')).toBeNull();
    const line = result.output.split('\n').find((text) => text.includes('"event":"oidc.discovery_failed"'));
    expect(line, `no oidc.discovery_failed line\n--- server output ---\n${result.output}`).toBeDefined();
    const logged = JSON.parse(line ?? '{}') as { fields?: unknown };
    expect(logged.fields).toEqual({ zone: 'gateway', stage: 'readiness', reason: 'network' });
    expect(result.output).not.toContain('readiness.runtime_failed');
  });
});

// SMA-795. The approval path holds a bearer token. Both cases run on the built server and assert
// that the token appears in no log line, and that sign-in returns to the approval path.
describe('GET /gateway/approvals/<token> on the built server (SMA-795)', () => {
  const T = `v1.${'A'.repeat(43)}.${'B'.repeat(43)}`;
  const RETURN_TO_COOKIE = '__Host-pgs_rt';
  const APPROVAL_PATH = `/gateway/approvals/${T}`;

  it('a request with no cookie redirects to sign-in with the approval path', async () => {
    const result = await getWith(`/gateway/approvals/${T}`, { gateway: '/gateway' });
    expect(result.status).toBe(307);
    const location = new URL(result.headers.get('location') ?? '', 'https://console.example.test');
    expect(location.pathname).toBe('/gateway/auth/login');
    expect(location.search).toBe('');
    expect(setCookieValue(result.headers, RETURN_TO_COOKIE)).toBe(encodeURIComponent(APPROVAL_PATH));
    expect(result.headers.get('referrer-policy')).toBe('no-referrer');
    expect(result.headers.get('cache-control')).toContain('no-store');
    expect(result.output).not.toContain(T);
  });

  it('a stale cookie redirects to sign-in with the approval path', async () => {
    const result = await getWith(
      `/gateway/approvals/${T}`,
      { gateway: '/gateway' },
      { env: { PAIGASUS_AGENTS_GRPC_URL: 'http://127.0.0.1:1' }, requestHeaders: { cookie: `${SESSION_COOKIE}=unknown` } },
    );
    expect(result.status).toBe(307);
    const location = new URL(result.headers.get('location') ?? '', 'https://console.example.test');
    expect(location.pathname).toBe('/gateway/auth/login');
    expect(location.search).toBe('');
    expect(setCookieValue(result.headers, RETURN_TO_COOKIE)).toBe(encodeURIComponent(APPROVAL_PATH));
    expect(result.headers.get('referrer-policy')).toBe('no-referrer');
    expect(result.headers.get('cache-control')).toContain('no-store');
    expect(result.output).not.toContain(T);
  });
});
