// SPDX-License-Identifier: Apache-2.0
//
// The e2e stack, ONE per worker (workers: 1, so one per run; Playwright starts a new worker, and with
// it a new stack, after a failed test):
//
//   browser --https--> TLS terminator --http--> standalone server.js --h2c--> fake IAM (gRPC)
//                                                    |  \--http--> fake IAM (GET /v1/service-info)
//                                                    |  \--h2/TLS-> fake agent host (gRPC, SMA-1064)
//                                                    |  \--http--> fake agent host (GET /v1/service-info)
//                                                    |  \--http--> fake gateway (POST /agents/{label}/ag-ui)
//                                                    \--https--> fake IdP (NODE_EXTRA_CA_CERTS)
//
// The terminator forwards Host and sets X-Forwarded-Proto: https, so PAIGASUS_PUBLIC_ORIGIN is a real
// https origin and the __Host- cookies work.
import { spawn, type ChildProcess } from 'node:child_process';
import { once } from 'node:events';
import { createServer } from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { test as base } from '@playwright/test';
import {
  startFakeAgents,
  startFakeGateway,
  startFakeIam,
  startFakeIdp,
  startTlsTerminator,
  testTls,
  type FakeAgents,
  type FakeGateway,
  type FakeIam,
  type FakeIdp,
} from '@paigasus/console-core/testing';
import { startFakeAgentGateway, type FakeAgentGateway } from '../../support/fake-agent-gateway';
import { ORG_ID } from './ids';
import { STANDALONE_APP_DIR } from './paths';
import { createOps, type Ops } from './ops-world';
import { AGENTS_DESCRIPTOR, agentsHandlers, EXTERNAL_AGENT_LABEL, IAM_DESCRIPTOR, iamHandlers, type WorldOptions } from './world';

// A longer limit in CI ONLY: the load of other tasks makes the start of the server slow there. The
// `timeout` of the worker fixture below covers MAX_START_ATTEMPTS waits of this length.
const isCI = !!process.env.CI;
const READY_TIMEOUT_MS = isCI ? 120_000 : 60_000;
const PROBE_TIMEOUT_MS = 2_000;
const STOP_TIMEOUT_MS = 5_000;
const MAX_START_ATTEMPTS = 3;
/** Not the default root of testTls(), so the agent host has another certificate than the other fakes. */
const AGENTS_TLS_ROOT = path.join(os.tmpdir(), 'paigasus-agents-console-agent-host-tls');

export type Harness = {
  readonly origin: string;
  readonly iam: FakeIam;
  readonly idp: FakeIdp;
  /** The gRPC side of the agent host. */
  readonly agents: FakeAgents;
  /** The HTTP side of the agent host: a plain `GET /v1/service-info` server. */
  readonly agentsHttp: FakeGateway;
  /** The gateway that the call page uses (SMA-1069). */
  readonly gateway: FakeAgentGateway;
  /** `origin + path`. `path` is the full path that the browser sees, for example `/agents/overview`. */
  url(path: string): string;
  /** Everything that the server wrote to stdout and stderr since it started. */
  serverOutput(): string;
  /**
   * Script the fakes for the current test. The auto fixture below resets them before each test. Returns
   * the operator world: its log, its holds and the state of the event.
   */
  useWorld(options?: WorldOptions): Ops;
};

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const probe = createServer();
    probe.once('error', reject);
    probe.listen(0, '127.0.0.1', () => {
      const address = probe.address();
      if (address === null || typeof address === 'string') {
        probe.close();
        reject(new Error('could not read the probe port'));
        return;
      }
      probe.close(() => resolve(address.port));
    });
  });
}

async function stop(child: ChildProcess): Promise<void> {
  if (child.exitCode !== null || child.signalCode !== null) return;
  const exited = once(child, 'exit').then(() => 'exited' as const);
  child.kill('SIGTERM');
  let timeoutHandle: NodeJS.Timeout | undefined;
  const timeout = new Promise<'timeout'>((resolve) => {
    timeoutHandle = setTimeout(() => resolve('timeout'), STOP_TIMEOUT_MS);
  });
  try {
    if ((await Promise.race([exited, timeout])) === 'timeout') {
      child.kill('SIGKILL');
      await exited;
    }
  } finally {
    clearTimeout(timeoutHandle);
  }
}

/** 'ready', or 'exited' when the process died first (a port race: the caller retries). */
async function waitForHealth(url: string, child: ChildProcess, output: () => string): Promise<'ready' | 'exited'> {
  const deadline = Date.now() + READY_TIMEOUT_MS;
  while (Date.now() < deadline) {
    if (child.exitCode !== null || child.signalCode !== null) return 'exited';
    try {
      const response = await fetch(url, { signal: AbortSignal.timeout(PROBE_TIMEOUT_MS) });
      if (response.ok) return 'ready';
      // A 500 here is a configuration failure at the first request. It never recovers: fail now.
      if (response.status >= 500) throw new Error(`GET ${url} answered ${String(response.status)}\n--- server output ---\n${output()}`);
    } catch (error) {
      if (error instanceof Error && error.message.startsWith('GET ')) throw error;
      // Not listening yet, or the probe timed out.
    }
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
  throw new Error(`the agents-console server did not answer ${url} within ${String(READY_TIMEOUT_MS)} ms\n--- server output ---\n${output()}`);
}

/**
 * The environment of the parent minus anything that can leak into the server or configure it wrongly.
 * NODE_ENV is STATED, not inherited: this is a production build, and the parent is the Playwright
 * runner.
 */
function serverEnv(values: Readonly<Record<string, string>>): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = { NODE_ENV: 'production' };
  for (const [key, value] of Object.entries(process.env)) {
    if (key === 'NODE_ENV' || key.startsWith('PAIGASUS_') || key.startsWith('__NEXT')) continue;
    env[key] = value;
  }
  return { ...env, ...values };
}

/** Runs every close step in order, also after one throws, so one failed step cannot leak the rest. */
async function closeInOrder(steps: readonly (() => Promise<void>)[]): Promise<void> {
  const failures: unknown[] = [];
  for (const step of steps) {
    try {
      await step();
    } catch (error) {
      failures.push(error);
    }
  }
  if (failures.length > 0) throw new AggregateError(failures, `${String(failures.length)} of ${String(steps.length)} close steps failed`);
}

async function startStack(): Promise<{ harness: Harness; close: () => Promise<void> }> {
  const tls = testTls();
  // Everything that started so far, NEWEST FIRST: the order to close it in. The worker fixture gets no
  // `close` from a start that threw, so a start step that throws closes all of it before the error goes
  // up. Without this, the server.js child, the terminator and the fakes stay alive after a failed start.
  const started: (() => Promise<void>)[] = [];
  try {
    const idp = await startFakeIdp({ cert: tls });
    started.unshift(() => idp.close());
    const iam = await startFakeIam({ handlers: iamHandlers() });
    started.unshift(() => iam.close());
    iam.setServiceInfo(IAM_DESCRIPTOR);
    // TLS with a certificate of its OWN: NODE_EXTRA_CA_CERTS below does not trust it, so every page of
    // every spec proves PAIGASUS_AGENTS_GRPC_CA_PATH (SMA-1064). The integration tier covers h2c.
    const agentsTls = testTls({ root: AGENTS_TLS_ROOT });
    const agents = await startFakeAgents({ handlers: agentsHandlers(), tls: agentsTls });
    started.unshift(() => agents.close());
    // The fake gateway is a plain service-info server, so it also plays the HTTP side of the agent host.
    const agentsHttp = await startFakeGateway({ descriptor: AGENTS_DESCRIPTOR });
    started.unshift(() => agentsHttp.close());
    const gateway = await startFakeAgentGateway({ org: ORG_ID, label: EXTERNAL_AGENT_LABEL });
    started.unshift(() => gateway.close());

    let output = '';
    const failures: string[] = [];
    for (let attempt = 1; attempt <= MAX_START_ATTEMPTS; attempt += 1) {
      const port = await freePort();
      const terminator = await startTlsTerminator({ target: `http://127.0.0.1:${String(port)}`, tls });
      const closeTerminator = (): Promise<void> => terminator.close();
      started.unshift(closeTerminator);
      output = '';
      const child = spawn(process.execPath, [path.join(STANDALONE_APP_DIR, 'server.js')], {
        cwd: STANDALONE_APP_DIR,
        stdio: ['ignore', 'pipe', 'pipe'],
        env: serverEnv({
          PORT: String(port),
          HOSTNAME: '127.0.0.1',
          NEXT_TELEMETRY_DISABLED: '1',
          NODE_EXTRA_CA_CERTS: tls.certPath,
          PAIGASUS_ZONE: 'agents',
          // ONE zone: createAuthRuntime refuses the memory store for two zones.
          PAIGASUS_ZONES: JSON.stringify({ agents: '/agents' }),
          PAIGASUS_OIDC_ISSUER: idp.issuer,
          PAIGASUS_OIDC_CLIENT_ID: idp.clientId,
          PAIGASUS_OIDC_CLIENT_SECRET: idp.clientSecret,
          PAIGASUS_PUBLIC_ORIGIN: terminator.origin,
          PAIGASUS_SESSION_STORE: 'memory',
          PAIGASUS_SERVICES: JSON.stringify({ iam: iam.httpUrl, agents: agentsHttp.url, gateway: gateway.url }),
          PAIGASUS_IAM_GRPC_URL: iam.grpcUrl,
          PAIGASUS_AGENTS_GRPC_URL: agents.grpcUrl,
          PAIGASUS_AGENTS_GRPC_CA_PATH: agentsTls.certPath,
          // Each render probes again, so no test reads a descriptor of an earlier test.
          PAIGASUS_DISCOVERY_NEGATIVE_MS: '1',
          PAIGASUS_DISCOVERY_FRESH_MS: '2',
          PAIGASUS_DISCOVERY_STALE_MS: '3',
        }),
      });
      const stopChild = (): Promise<void> => stop(child);
      started.unshift(stopChild);
      const capture = (chunk: Buffer): void => {
        output += chunk.toString('utf8');
      };
      child.stdout?.on('data', capture);
      child.stderr?.on('data', capture);

      const state = await waitForHealth(`http://127.0.0.1:${String(port)}/agents/healthz`, child, () => output);
      if (state === 'ready') {
        let current = createOps();
        const harness: Harness = {
          origin: terminator.origin,
          iam,
          idp,
          agents,
          agentsHttp,
          gateway,
          url: (fullPath) => `${terminator.origin}${fullPath}`,
          serverOutput: () => output,
          useWorld: (options = {}) => {
            // A call that an earlier test held must not stay in the host.
            current.releaseAll();
            // The call lists of the fake belong to the worker, so each test starts with empty ones.
            agents.operatorCalls.length = 0;
            agents.registryCalls.length = 0;
            agents.externalCalls.length = 0;
            agents.calls.length = 0;
            gateway.reset();
            current = createOps(options.ops);
            iam.setHandlers(iamHandlers(options));
            agents.setHandlers(agentsHandlers(options, current));
            // A test that changed the descriptor gets the default one again.
            agentsHttp.setServiceInfo(AGENTS_DESCRIPTOR);
            return current;
          },
        };
        // The server, then the terminator in front of it, then the fakes.
        return { harness, close: () => closeInOrder(started.splice(0)) };
      }
      failures.push(`attempt ${String(attempt)}: the server exited before it answered\n${output}`);
      // The server of this attempt exited first (a port race). Remove its two entries (the newest two)
      // and close them. The fakes stay up for the next attempt.
      started.splice(0, 2);
      await closeInOrder([stopChild, closeTerminator]);
    }
    throw new Error(`the agents-console server failed to start after ${String(MAX_START_ATTEMPTS)} attempts:\n${failures.join('\n')}`);
  } catch (error) {
    // Close what started, then throw the START error again: it tells why the stack is not up. A close
    // failure goes to stderr, because it must not hide the start error.
    await closeInOrder(started.splice(0)).catch((closeError: unknown) => {
      console.error('the e2e stack failed to start, and closing what had started failed too:', closeError);
    });
    throw error;
  }
}

export const test = base.extend<{ world: undefined }, { harness: Harness }>({
  harness: [
    // eslint-disable-next-line no-empty-pattern -- Playwright requires an object pattern as the first argument.
    async ({}, use) => {
      const { harness, close } = await startStack();
      try {
        await use(harness);
      } finally {
        await close();
      }
    },
    // More than MAX_START_ATTEMPTS * READY_TIMEOUT_MS, so the error of startStack() comes before the
    // timeout of this fixture, which names no reason.
    { scope: 'worker', timeout: isCI ? 420_000 : 240_000 },
  ],
  // Before EVERY test: the default world. A test that needs another world calls harness.useWorld(...)
  // itself, after this reset.
  world: [
    async ({ harness }, use) => {
      harness.useWorld();
      await use(undefined);
      // The next world releases each call that this test left held, so the server action ends.
      harness.useWorld();
    },
    { auto: true },
  ],
});

export { expect } from '@playwright/test';
