// SPDX-License-Identifier: Apache-2.0
//
// SMA-972. The CA option against a real TLS server. The wiring test proves which arguments the
// session manager gets; this file proves that those arguments change which certificate is trusted.
//
// The certificates are made at run time with `openssl`, as the other test helpers in ts/ do, so
// the repository holds no private key.
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createSecureServer } from 'node:http2';
import type { Http2SecureServer, ServerHttp2Session } from 'node:http2';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, afterEach, beforeAll, describe, expect, it } from 'vitest';
import { Code, ConnectError } from '@connectrpc/connect';
import { connectNodeAdapter } from '@connectrpc/connect-node';
import { ServiceInfoService, createIamClient, disposeTransports } from '../src/iam.js';

let dir: string;
let server: Http2SecureServer;
let baseUrl: string;
let serverCa: string;
let otherCa: string;
let calls = 0;
const sessions = new Set<ServerHttp2Session>();

function openssl(...args: string[]): void {
  execFileSync('openssl', args, { cwd: dir, stdio: 'ignore' });
}

const NEW_KEY = ['-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1', '-nodes'];

function makeCa(name: string): string {
  openssl('req', '-x509', ...NEW_KEY, '-keyout', `${name}.key`, '-out', `${name}.pem`, '-days', '1', '-subj', `/CN=${name}`);
  return readFileSync(join(dir, `${name}.pem`), 'utf8');
}

beforeAll(async () => {
  dir = mkdtempSync(join(tmpdir(), 'paigasus-sdk-tls-'));
  serverCa = makeCa('server-ca');
  otherCa = makeCa('other-ca');

  openssl('req', '-new', ...NEW_KEY, '-keyout', 'leaf.key', '-out', 'leaf.csr', '-subj', '/CN=localhost');
  writeFileSync(join(dir, 'leaf.ext'), 'subjectAltName=DNS:localhost,IP:127.0.0.1\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n');
  openssl('x509', '-req', '-in', 'leaf.csr', '-CA', 'server-ca.pem', '-CAkey', 'server-ca.key', '-CAcreateserial', '-days', '1', '-extfile', 'leaf.ext', '-out', 'leaf.pem');

  server = createSecureServer(
    { key: readFileSync(join(dir, 'leaf.key')), cert: readFileSync(join(dir, 'leaf.pem')) },
    connectNodeAdapter({
      routes: (router) => {
        router.service(ServiceInfoService, {
          getServiceInfo: () => {
            calls += 1;
            return {};
          },
        });
      },
    }),
  );
  server.on('session', (session) => {
    sessions.add(session);
    session.on('close', () => sessions.delete(session));
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  baseUrl = `https://127.0.0.1:${String((server.address() as AddressInfo).port)}`;
});

afterEach(() => {
  disposeTransports();
  calls = 0;
});

afterAll(async () => {
  disposeTransports();
  for (const session of sessions) session.destroy();
  // `server` is unset when beforeAll failed early. The directory holds private keys, so it is
  // removed in each case.
  try {
    await new Promise<void>((resolve) => (server === undefined ? resolve() : server.close(() => resolve())));
  } finally {
    if (dir !== undefined) rmSync(dir, { recursive: true, force: true });
  }
});

function call(caCertPem?: string): Promise<unknown> {
  const client = createIamClient(ServiceInfoService, caCertPem === undefined ? { baseUrl } : { baseUrl, caCertPem }, { anonymous: true });
  return client.getServiceInfo({});
}

async function expectUntrusted(promise: Promise<unknown>): Promise<void> {
  const error = await promise.then(
    () => {
      throw new Error('expected the call to reject, but it resolved');
    },
    (reason: unknown) => reason,
  );
  expect(error).toBeInstanceOf(ConnectError);
  // The reason is the certificate, not a refused connection or a timeout. connect-node reports a
  // handshake failure as Internal, not as Unavailable.
  expect((error as ConnectError).code).toBe(Code.Internal);
  expect((error as ConnectError).cause).toMatchObject({ code: 'UNABLE_TO_VERIFY_LEAF_SIGNATURE' });
  expect(calls).toBe(0);
}

describe('a transport with caCertPem, against a TLS server (SMA-972)', () => {
  it('completes a call with the CA of the server', async () => {
    await expect(call(serverCa)).resolves.toBeDefined();
    expect(calls).toBe(1);
  });

  it('fails with another CA', async () => {
    await expectUntrusted(call(otherCa));
  });

  it('fails with no CA, because the default roots do not hold the private CA', async () => {
    await expectUntrusted(call());
  });

  it('completes a call with a bundle of both CAs', async () => {
    await expect(call(`${otherCa}${serverCa}`)).resolves.toBeDefined();
    expect(calls).toBe(1);
  });
});
