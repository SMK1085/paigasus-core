// SPDX-License-Identifier: Apache-2.0
//
// SMA-972. PAIGASUS_IAM_GRPC_CA_PATH: the schema that reads and checks the CA file, and the way
// the PEM text reaches the transports of the IAM clients. The certificates are made at run time.
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { createIamClient } from '@paigasus/sdk/iam';
import type { ConsoleCoreConfig } from '../../src/config-shape';
import { gatewayGrpcCaShape, iamGrpcCaShape } from '../../src/iam-ca';
import { logger } from '../../src/logger';
import { createConsoleRuntime } from '../../src/runtime';
import { testTls } from '../../testing/tls';

// The real factory, wrapped, so a test can read the transport options of each client.
vi.mock('@paigasus/sdk/iam', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@paigasus/sdk/iam')>();
  return { ...actual, createIamClient: vi.fn(actual.createIamClient) };
});

const schema = iamGrpcCaShape.PAIGASUS_IAM_GRPC_CA_PATH;

let dir: string;
let first: string;
let second: string;
let key: string;

beforeAll(() => {
  dir = mkdtempSync(path.join(tmpdir(), 'paigasus-iam-ca-'));
  const one = testTls({ root: path.join(dir, 'one') });
  const two = testTls({ root: path.join(dir, 'two') });
  first = one.cert;
  second = two.cert;
  key = one.key;
});

afterAll(() => {
  if (dir !== undefined) rmSync(dir, { recursive: true, force: true });
});

function file(name: string, content: string): string {
  const target = path.join(dir, name);
  writeFileSync(target, content);
  return target;
}

/** A line of base64 from the body of a PEM block: text that no message may show. */
function bodyLine(pem: string): string {
  return pem.split('\n')[1] ?? '';
}

describe('PAIGASUS_IAM_GRPC_CA_PATH', () => {
  it('is undefined when the variable is not set', () => {
    expect(schema.parse(undefined)).toBeUndefined();
  });

  it('accepts a file with one certificate', () => {
    const target = file('one.pem', first);
    expect(schema.parse(target)).toStrictEqual({ path: target, pem: first });
  });

  it('accepts two certificates with comments, and keeps the certificates only', () => {
    const target = file('two.pem', `# the old CA\n${first}# the new CA\n${second}`);
    expect(schema.parse(target)).toStrictEqual({ path: target, pem: `${first}${second}` });
  });

  // Each form broke the TLS handshake, or lost a CA, when TLS got the raw text of the file.
  it.each([
    ['a BOM', () => `\uFEFF${first}${second}`],
    ['CRLF line ends', () => `${first}${second}`.replaceAll('\n', '\r\n')],
    ['text after an END marker', () => `${first.trimEnd()} # the old CA\n${second}`],
    ['an indented second certificate marker', () => `${first}  ${second}`],
  ])('accepts %s, and gives clean PEM', (label, content) => {
    expect(schema.parse(file(`${label.replaceAll(' ', '-')}.pem`, content()))?.pem).toBe(`${first}${second}`);
  });

  function refused(value: string): string {
    const result = schema.safeParse(value);
    expect(result.success).toBe(false);
    const message = (result.error?.issues ?? []).map((issue) => issue.message).join('; ');
    expect(message).not.toBe('');
    return message;
  }

  it('refuses the empty value', () => {
    refused('');
  });

  it('refuses a relative path, even to a good file', () => {
    const target = file('relative.pem', first);
    refused(path.relative(process.cwd(), target));
  });

  it('refuses a missing file', () => {
    refused(path.join(dir, 'no-such-file.pem'));
  });

  it('refuses a directory', () => {
    const target = path.join(dir, 'a-directory');
    mkdirSync(target);
    refused(target);
  });

  it.each([
    ['an empty file', () => ''],
    ['a file with text only', () => 'not a certificate\n'],
    ['a block that is no certificate', () => '-----BEGIN CERTIFICATE-----\nbm90IGEgY2VydGlmaWNhdGU=\n-----END CERTIFICATE-----\n'],
    ['a block with no end line', () => first.replace('-----END CERTIFICATE-----', '')],
    ['a good block and then a bad block', () => `${first}-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n`],
    ['a good block and then a cut block', () => `${first}-----BEGIN CERTIFICATE-----\n${bodyLine(second)}\n`],
    ['a cut block before a good block', () => `-----BEGIN CERTIFICATE-----\n${bodyLine(second)}\n${first}`],
    ['a cut TRUSTED CERTIFICATE block before a good block', () => `-----BEGIN TRUSTED CERTIFICATE-----\n${bodyLine(second)}\n${first}`],
    ['a cut block of another label before a good block', () => `-----BEGIN X509 CRL-----\nAAAA\n${first}`],
    ['a complete block of another label', () => `${first}-----BEGIN X509 CRL-----\nAAAA\n-----END X509 CRL-----\n`],
    ['a TRUSTED CERTIFICATE label', () => `${first}${second.replaceAll('CERTIFICATE', 'TRUSTED CERTIFICATE')}`],
    ['a marker with a dash too few', () => `${first}${second.replace('-----BEGIN CERTIFICATE-----', '-----BEGIN CERTIFICATE----')}`],
    ['a block whose BEGIN marker lost a leading dash', () => `${first}${second.replace('-----BEGIN CERTIFICATE-----', '----BEGIN CERTIFICATE-----')}`],
    ['a block in lower case', () => `${first}${second.replace('-----BEGIN CERTIFICATE-----', '-----begin certificate-----').replace('-----END CERTIFICATE-----', '-----end certificate-----')}`],
  ])('refuses %s', (label, content) => {
    const message = refused(file(`${label.replaceAll(' ', '-')}.pem`, content()));
    expect(message).not.toContain(bodyLine(first));
    expect(message).not.toContain(bodyLine(second));
    expect(message).not.toContain('bm90IGEg');
  });

  it.each(['PRIVATE KEY', 'RSA PRIVATE KEY', 'EC PRIVATE KEY', 'ENCRYPTED PRIVATE KEY'])('refuses a file with a %s block, also next to a valid certificate', (label) => {
    const block = key.replaceAll('PRIVATE KEY', label);
    const message = refused(file(`${label.replaceAll(' ', '-')}.key.pem`, `${first}${block}`));
    expect(message).not.toContain(bodyLine(key));
  });

  it.each([
    ['a key marker with a dash too few', () => `${first}----BEGIN PRIVATE KEY-----\n${bodyLine(key)}\n`],
    ['the words PRIVATE KEY in a comment', () => `# holds no PRIVATE KEY\n${first}`],
  ])('refuses %s', (label, content) => {
    const message = refused(file(`${label.replaceAll(' ', '-')}.pem`, content()));
    expect(message).toBe('must not hold a private key');
  });
});

describe('PAIGASUS_GATEWAY_GRPC_CA_PATH (SMA-1149)', () => {
  const gateway = gatewayGrpcCaShape.PAIGASUS_GATEWAY_GRPC_CA_PATH;

  it('is undefined when the variable is not set', () => {
    expect(gateway.parse(undefined)).toBeUndefined();
  });

  it('gives the path and the clean PEM of the file', () => {
    const target = file('gateway.pem', `# the gateway CA\n${first}`);
    expect(gateway.parse(target)).toStrictEqual({ path: target, pem: first });
  });

  it('refuses the empty value and a missing file', () => {
    expect(gateway.safeParse('').success).toBe(false);
    expect(gateway.safeParse(path.join(dir, 'no-such-gateway.pem')).success).toBe(false);
  });
});

const IAM_CONFIG: ConsoleCoreConfig = {
  PAIGASUS_IAM_GRPC_URL: 'https://iam.internal:9090',
  PAIGASUS_SESSION_STORE: 'memory',
  PAIGASUS_SESSION_REDIS_TIMEOUT_MS: 1_000,
  PAIGASUS_SERVICES: {},
  PAIGASUS_DISCOVERY_NEGATIVE_MS: 1,
  PAIGASUS_DISCOVERY_FRESH_MS: 1,
  PAIGASUS_DISCOVERY_STALE_MS: 1,
  PAIGASUS_DISCOVERY_PROBE_TIMEOUT_MS: 1,
  PAIGASUS_DISCOVERY_LOCK_WAIT_MS: 1,
  PAIGASUS_DISCOVERY_LOCK_TTL_MS: 1,
};

/** The transport options of the clients that `iamClientsForToken` builds over `config`. */
function transportsOf(config: ConsoleCoreConfig): unknown[] {
  const runtime = createConsoleRuntime({ config: () => config, authRuntime: () => Promise.reject(new Error('not used')), logger });
  runtime.iamClientsForToken('token');
  return vi.mocked(createIamClient).mock.calls.map((call) => call[1]);
}

describe('iamClientsForToken', () => {
  beforeEach(() => {
    vi.mocked(createIamClient).mockClear();
  });

  it('gives the CA text to the transport of all ten IAM clients', () => {
    const pem = readFileSync(file('runtime.pem', first), 'utf8');
    const transports = transportsOf({ ...IAM_CONFIG, PAIGASUS_IAM_GRPC_CA_PATH: { path: '/ca.pem', pem } });
    expect(transports).toHaveLength(10);
    for (const transport of transports) expect(transport).toStrictEqual({ baseUrl: 'https://iam.internal:9090', caCertPem: pem });
  });

  // The config parse has no rule across two keys, so this is where the pair fails (see the READMEs).
  it('throws for an http: address with a CA, and the message holds no PEM text', () => {
    let message = '';
    try {
      transportsOf({ ...IAM_CONFIG, PAIGASUS_IAM_GRPC_URL: 'http://iam.internal:9090', PAIGASUS_IAM_GRPC_CA_PATH: { path: '/ca.pem', pem: first } });
    } catch (err) {
      message = err instanceof Error ? err.message : String(err);
    }
    expect(message).toMatch(/http: base URL/);
    expect(message).not.toContain('BEGIN CERTIFICATE');
    expect(message).not.toContain(bodyLine(first));
  });

  it('gives no CA option when the variable is not set', () => {
    const transports = transportsOf(IAM_CONFIG);
    expect(transports).toHaveLength(10);
    for (const transport of transports) expect(transport).toStrictEqual({ baseUrl: 'https://iam.internal:9090' });
  });
});
