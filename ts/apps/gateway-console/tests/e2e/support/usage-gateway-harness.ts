// SPDX-License-Identifier: Apache-2.0
//
// The `usage-gateway` project's stack (SMA-1159), ONE per worker:
//
//   browser --https--> TLS terminator --http--> standalone server.js --h2 TLS--> REAL paigasus-gateway --http--> mock OpenAI
//                                                    |                                |   \--> Postgres (usage store)
//                                                    \------------h2c------------> REAL paigasus-iam --> Postgres
//
// Only the OIDC provider and the model vendor are fakes. Each usage record comes from a real chat
// call. The tests write nothing with SQL. The two Postgres containers are separate, so one test can
// stop the usage store and leave IAM alone.
import { spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import path from 'node:path';
import { test as base } from '@playwright/test';
import { GenericContainer, Wait, type StartedTestContainer } from 'testcontainers';
import { startFakeIdp, startTlsTerminator, issuedTestTls, type FakeIdp, type IssuedTlsMaterial } from '@paigasus/console-core/testing';
import { startGateway, type GatewayProcess } from './gateway-process';
import { writeGatewaySecrets, type GatewaySecrets } from './gateway-secrets';
import { closeInOrder, freePort, serverEnv, stop, waitForHealth } from './harness';
import { startIam, type IamProcess } from './iam-process';
import { MODELS, seedIam, type Seed } from './iam-setup';
import { DONE, delta, startMockOpenAi, type MockOpenAi } from './mock-openai';
import { STANDALONE_APP_DIR } from './paths';

const isCI = !!process.env.CI;
const MAX_START_ATTEMPTS = 3;
const AUDIENCE = 'paigasus-e2e';
/** The Postgres tag of the Rust suites (paigasus-test-docker). */
const POSTGRES_IMAGE = 'postgres:16-alpine';

/** The token counts of each answer of the mock. */
export const PROMPT_TOKENS = 1_000;
export const COMPLETION_TOKENS = 200;

const USAGE_CHUNK = `data: ${JSON.stringify({ id: 'chatcmpl-e2e', object: 'chat.completion.chunk', choices: [], usage: { prompt_tokens: PROMPT_TOKENS, completion_tokens: COMPLETION_TOKENS, total_tokens: PROMPT_TOKENS + COMPLETION_TOKENS } })}\n\n`;

export type Console = { readonly origin: string; url: (path: string) => string; serverOutput(): string; close(): Promise<void> };

export type UsageStack = Console & {
  readonly idp: FakeIdp;
  readonly iam: IamProcess;
  readonly gateway: GatewayProcess;
  readonly mock: MockOpenAi;
  readonly seed: Seed;
  readonly tls: IssuedTlsMaterial;
  /** The gRPC listener of the gateway, which serves TLS. */
  readonly gatewayGrpcUrl: string;
  /** One chat call through the gateway. It returns the HTTP status. */
  chat(token: string, model: string): Promise<number>;
  stopUsageStore(): Promise<void>;
  /** A second gateway with usage on and no `grpc_addr`, and a console for it. */
  withoutListener(): Promise<Console>;
};

async function startPostgres(database: string): Promise<{ url: string; container: StartedTestContainer }> {
  // A throwaway password of a container that only this run reaches.
  const password = randomBytes(12).toString('hex');
  const container = await new GenericContainer(POSTGRES_IMAGE)
    .withEnvironment({ POSTGRES_PASSWORD: password, POSTGRES_DB: database })
    .withExposedPorts(5432)
    // The first start runs the setup and restarts, so the second line is the one that counts.
    .withWaitStrategy(Wait.forLogMessage(/database system is ready to accept connections/, 2))
    .start();
  return { url: `postgres://postgres:${password}@127.0.0.1:${String(container.getMappedPort(5432))}/${database}`, container };
}

async function startConsole(opts: { tls: IssuedTlsMaterial; idp: FakeIdp; iam: IamProcess; gatewayUrl: string; gatewayGrpcUrl: string }): Promise<Console> {
  const failures: string[] = [];
  for (let attempt = 1; attempt <= MAX_START_ATTEMPTS; attempt += 1) {
    const port = await freePort();
    const terminator = await startTlsTerminator({ target: `http://127.0.0.1:${String(port)}`, tls: opts.tls });
    let output = '';
    const child = spawn(process.execPath, [path.join(STANDALONE_APP_DIR, 'server.js')], {
      cwd: STANDALONE_APP_DIR,
      stdio: ['ignore', 'pipe', 'pipe'],
      env: serverEnv({
        PORT: String(port),
        HOSTNAME: '127.0.0.1',
        NEXT_TELEMETRY_DISABLED: '1',
        NODE_EXTRA_CA_CERTS: opts.tls.caPath,
        PAIGASUS_ZONE: 'gateway',
        PAIGASUS_ZONES: JSON.stringify({ gateway: '/gateway' }),
        PAIGASUS_OIDC_ISSUER: opts.idp.issuer,
        PAIGASUS_OIDC_CLIENT_ID: opts.idp.clientId,
        PAIGASUS_OIDC_CLIENT_SECRET: opts.idp.clientSecret,
        PAIGASUS_PUBLIC_ORIGIN: terminator.origin,
        PAIGASUS_SESSION_STORE: 'memory',
        PAIGASUS_SERVICES: JSON.stringify({ iam: opts.iam.httpUrl, gateway: opts.gatewayUrl }),
        PAIGASUS_IAM_GRPC_URL: opts.iam.grpcUrl,
        PAIGASUS_GATEWAY_GRPC_URL: opts.gatewayGrpcUrl,
        PAIGASUS_GATEWAY_GRPC_CA_PATH: opts.tls.caPath,
        PAIGASUS_DISCOVERY_NEGATIVE_MS: '1',
        PAIGASUS_DISCOVERY_FRESH_MS: '2',
        PAIGASUS_DISCOVERY_STALE_MS: '3',
      }),
    });
    const close = async (): Promise<void> => closeInOrder([() => stop(child), () => terminator.close()]);
    child.stdout?.on('data', (chunk: Buffer) => {
      output += chunk.toString('utf8');
    });
    child.stderr?.on('data', (chunk: Buffer) => {
      output += chunk.toString('utf8');
    });
    let state: 'ready' | 'exited';
    try {
      state = await waitForHealth(`http://127.0.0.1:${String(port)}/gateway/healthz`, child, () => output);
    } catch (error) {
      await close();
      throw error;
    }
    if (state === 'ready') return { origin: terminator.origin, url: (fullPath) => `${terminator.origin}${fullPath}`, serverOutput: () => output, close };
    failures.push(`attempt ${String(attempt)}: the server exited before it answered\n${output}`);
    await close();
  }
  throw new Error(`the gateway-console server failed to start after ${String(MAX_START_ATTEMPTS)} attempts:\n${failures.join('\n')}`);
}

const usageEnv = (databaseUrl: string): Record<string, string> => ({
  GATEWAY_USAGE__ENABLED: 'true',
  GATEWAY_USAGE__STORE__KIND: 'postgres',
  GATEWAY_USAGE__STORE__DATABASE_URL: databaseUrl,
});

async function startStack(): Promise<{ stack: UsageStack; close: () => Promise<void> }> {
  const tls = issuedTestTls();
  const started: (() => Promise<unknown>)[] = [];
  const close = (): Promise<void> => closeInOrder(started.splice(0).map((step) => async () => void (await step())));
  started.unshift(() => Promise.resolve(tls.remove()));
  try {
    const iamDb = await startPostgres('paigasus_iam');
    started.unshift(() => iamDb.container.stop());
    const usageDb = await startPostgres('paigasus_usage');
    let usageStopped = false;
    const stopUsageStore = async (): Promise<void> => {
      if (usageStopped) return;
      usageStopped = true;
      await usageDb.container.stop();
    };
    started.unshift(stopUsageStore);
    const secrets: GatewaySecrets = writeGatewaySecrets();
    started.unshift(() => Promise.resolve(secrets.remove()));
    const idp = await startFakeIdp({ cert: tls, accessTokenAudience: AUDIENCE });
    started.unshift(() => idp.close());
    const iam = await startIam({
      IAM_DATABASE_URL: iamDb.url,
      IAM_AUTHN__ISSUERS: `[{issuer="${idp.issuer}",audiences=["${AUDIENCE}"]}]`,
      IAM_AUTHN__EXTRA_CA_BUNDLE_PATH: tls.caPath,
      IAM_API_KEYS__PEPPER: randomBytes(32).toString('base64'),
      IAM_AUTHZ__BOOTSTRAP_ADMINS: `[{issuer="${idp.issuer}",subject="platform-admin"}]`,
      IAM_MODEL_CREDENTIALS__RECIPIENT_PUBLIC_KEY_FILE: secrets.publicKeyFile,
      IAM_METRICS__ENABLED: 'false',
      IAM_OUTBOX__RELAY_ENABLED: 'false',
    });
    started.unshift(() => iam.close());
    const seed = await seedIam(iam.httpUrl, idp).catch((error: unknown) => {
      throw new Error(`the setup of IAM failed\n--- IAM output ---\n${iam.output().slice(-4_000)}`, { cause: error });
    });
    secrets.setServiceCredential(seed.gatewayToken);
    const mock = await startMockOpenAi();
    started.unshift(() => mock.close());
    mock.setMode({ kind: 'complete', body: `${delta('ok')}${USAGE_CHUNK}${DONE}` });

    const grpcPort = await freePort();
    const gatewayOptions = { iamGrpcUrl: iam.grpcUrl, openAiUrl: mock.url, modelKeyFile: secrets.modelKeyFile, serviceCredentialFile: secrets.serviceCredentialFile };
    const gateway = await startGateway({
      ...gatewayOptions,
      env: { ...usageEnv(usageDb.url), GATEWAY_GRPC_ADDR: `127.0.0.1:${String(grpcPort)}`, GATEWAY_GRPC_TLS__CERT_PATH: tls.certPath, GATEWAY_GRPC_TLS__KEY_PATH: tls.keyPath },
    });
    started.unshift(() => gateway.close());
    const gatewayGrpcUrl = `https://127.0.0.1:${String(grpcPort)}`;

    const chat = async (token: string, model: string): Promise<number> => {
      const response = await fetch(`${gateway.url}/v1/chat/completions`, {
        method: 'POST',
        headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json' },
        body: JSON.stringify({ model, stream: true, messages: [{ role: 'user', content: 'hello' }] }),
        signal: AbortSignal.timeout(30_000),
      });
      await response.text();
      return response.status;
    };
    // The calls that each row reads. The order by requests puts the cheap model first; the order by
    // cost puts the expensive model first.
    const calls: readonly (readonly [string, string])[] = [
      [seed.ada.token, MODELS.cheap.name],
      [seed.ada.token, MODELS.cheap.name],
      [seed.ada.token, MODELS.cheap.name],
      [seed.ada.token, MODELS.expensive.name],
      [seed.bob.token, MODELS.cheap.name],
      [seed.bob.token, MODELS.unpriced.name],
      [seed.serviceAccountToken, MODELS.serviceOnly.name],
      [seed.teamAccountToken, MODELS.serviceOnly.name],
    ];
    for (const [token, model] of calls) {
      const status = await chat(token, model);
      if (status !== 200) throw new Error(`the seed call of ${model} answered ${String(status)}\n${gateway.output()}`);
    }
    // Organization B has no model, so the gateway refuses this call and still writes a record of it.
    // The rows of SMA-1164 use it as a record of another organization.
    await chat(seed.carol.token, MODELS.cheap.name);

    const main = await startConsole({ tls, idp, iam, gatewayUrl: gateway.url, gatewayGrpcUrl });
    started.unshift(() => main.close());

    const stack: UsageStack = {
      ...main,
      idp,
      iam,
      gateway,
      mock,
      seed,
      tls,
      gatewayGrpcUrl,
      chat,
      stopUsageStore,
      async withoutListener() {
        const other = await startGateway({ ...gatewayOptions, env: usageEnv(usageDb.url) });
        started.unshift(() => other.close());
        // The console has an address, as an operator who forgot grpc_addr gives it.
        const second = await startConsole({ tls, idp, iam, gatewayUrl: other.url, gatewayGrpcUrl });
        started.unshift(() => second.close());
        return second;
      },
    };
    return { stack, close };
  } catch (error) {
    await close().catch((closeError: unknown) => {
      console.error('the usage stack failed to start, and closing what had started failed too:', closeError);
    });
    throw error;
  }
}

export const test = base.extend<object, { stack: UsageStack }>({
  stack: [
    // eslint-disable-next-line no-empty-pattern -- Playwright requires an object pattern as the first argument.
    async ({}, use) => {
      const { stack, close } = await startStack();
      try {
        await use(stack);
      } finally {
        await close();
      }
    },
    // Two containers, a migration of IAM and of the usage store, and three processes.
    { scope: 'worker', timeout: isCI ? 600_000 : 360_000 },
  ],
});

export { expect } from '@playwright/test';
