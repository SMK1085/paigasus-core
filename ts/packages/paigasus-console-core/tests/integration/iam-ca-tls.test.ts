// SPDX-License-Identifier: Apache-2.0
//
// SMA-972. The CA text of PAIGASUS_IAM_GRPC_CA_PATH against a real TLS server, through the SDK
// transport. OpenSSL stops at the first block that it cannot read and Node reports nothing, so only
// a handshake shows which CAs a text really gives. The certificates are made at run time.
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createSecureServer } from 'node:http2';
import type { Http2SecureServer, ServerHttp2Session } from 'node:http2';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { afterAll, afterEach, beforeAll, describe, expect, it } from 'vitest';
import { connectNodeAdapter } from '@connectrpc/connect-node';
import { ServiceInfoService, createIamClient, disposeTransports } from '@paigasus/sdk/iam';
import { iamGrpcCaShape } from '../../src/iam-ca';

let dir: string;
let server: Http2SecureServer;
let baseUrl: string;
let bundle: string;
const sessions = new Set<ServerHttp2Session>();

function openssl(...args: string[]): void {
  execFileSync('openssl', args, { cwd: dir, stdio: 'ignore' });
}

const NEW_KEY = ['-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1', '-nodes'];

function makeCa(name: string): string {
  openssl('req', '-x509', ...NEW_KEY, '-keyout', `${name}.key`, '-out', `${name}.pem`, '-days', '1', '-subj', `/CN=${name}`);
  return readFileSync(path.join(dir, `${name}.pem`), 'utf8');
}

beforeAll(async () => {
  dir = mkdtempSync(path.join(tmpdir(), 'paigasus-iam-ca-tls-'));
  const oldCa = makeCa('old-ca');
  const newCa = makeCa('new-ca');
  // A comment on the END line of the FIRST certificate. The server is signed by the SECOND CA.
  bundle = `${oldCa.trimEnd()} # the old CA\n${newCa}`;

  openssl('req', '-new', ...NEW_KEY, '-keyout', 'leaf.key', '-out', 'leaf.csr', '-subj', '/CN=localhost');
  writeFileSync(path.join(dir, 'leaf.ext'), 'subjectAltName=DNS:localhost,IP:127.0.0.1\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n');
  openssl('x509', '-req', '-in', 'leaf.csr', '-CA', 'new-ca.pem', '-CAkey', 'new-ca.key', '-CAcreateserial', '-days', '1', '-extfile', 'leaf.ext', '-out', 'leaf.pem');

  server = createSecureServer(
    { key: readFileSync(path.join(dir, 'leaf.key')), cert: readFileSync(path.join(dir, 'leaf.pem')) },
    connectNodeAdapter({ routes: (router) => void router.service(ServiceInfoService, { getServiceInfo: () => ({}) }) }),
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
});

afterAll(async () => {
  disposeTransports();
  for (const session of sessions) session.destroy();
  // `server` is unset when beforeAll failed early. The directory holds private keys.
  try {
    await new Promise<void>((resolve) => (server === undefined ? resolve() : server.close(() => resolve())));
  } finally {
    if (dir !== undefined) rmSync(dir, { recursive: true, force: true });
  }
});

function call(caCertPem: string): Promise<unknown> {
  return createIamClient(ServiceInfoService, { baseUrl, caCertPem }, { anonymous: true }).getServiceInfo({});
}

describe('the CA text of the config, in a TLS handshake (SMA-972)', () => {
  // The control: without it, the test below would also pass if Node read the raw text.
  it('the raw text of the file does not trust the second CA', async () => {
    await expect(call(bundle)).rejects.toMatchObject({ cause: { code: 'UNABLE_TO_VERIFY_LEAF_SIGNATURE' } });
  });

  it('the text of the config trusts a server of the second CA', async () => {
    const file = path.join(dir, 'bundle.pem');
    writeFileSync(file, bundle);
    const ca = iamGrpcCaShape.PAIGASUS_IAM_GRPC_CA_PATH.parse(file);
    await expect(call(ca?.pem ?? '')).resolves.toBeDefined();
  });
});
