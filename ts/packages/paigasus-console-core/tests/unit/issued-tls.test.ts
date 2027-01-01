// SPDX-License-Identifier: Apache-2.0
//
// issuedTestTls() (SMA-1159): a test CA and a server certificate that a Rust TLS verifier accepts.
// usage-probe.ts: the probe of the real gateway listener. Both serve the `usage-gateway` e2e rows.
import { X509Certificate, createPrivateKey } from 'node:crypto';
import { existsSync } from 'node:fs';
import path from 'node:path';
import { Code } from '@connectrpc/connect';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { issuedTestTls, probeUsageReport, startFakeUsage, testTls, type FakeUsage, type IssuedTlsMaterial } from '../../testing/index';
import { usageError } from '../../testing/fake-usage';

const SERVER_AUTH = '1.3.6.1.5.5.7.3.1';

let tls: IssuedTlsMaterial;

beforeAll(() => {
  tls = issuedTestTls();
});

afterAll(() => {
  tls.remove();
});

describe('issuedTestTls', () => {
  it('gives a server certificate that is not a CA, for server authentication only, signed by its CA', () => {
    const leaf = new X509Certificate(tls.cert);
    const ca = new X509Certificate(tls.caCert);
    expect([ca.ca, leaf.ca]).toEqual([true, false]);
    expect(leaf.keyUsage).toEqual([SERVER_AUTH]);
    expect(leaf.verify(ca.publicKey)).toBe(true);
    expect(leaf.checkIssued(ca)).toBe(true);
    expect(leaf.checkHost('localhost')).toBe('localhost');
    expect(leaf.checkIP('127.0.0.1')).toBe('127.0.0.1');
    expect(leaf.checkPrivateKey(createPrivateKey(tls.key))).toBe(true);
  });

  it('removes its directory', () => {
    const other = issuedTestTls();
    const dir = path.dirname(other.certPath);
    expect(existsSync(other.caPath)).toBe(true);
    other.remove();
    expect(existsSync(dir)).toBe(false);
  });
});

describe('probeUsageReport', () => {
  let usage: FakeUsage;
  const seen: { scopePrn: string; seconds: bigint }[] = [];

  beforeAll(async () => {
    usage = await startFakeUsage({
      tls,
      handlers: {
        getUsageReport: (req) => {
          seen.push({ scopePrn: req.scopePrn, seconds: (req.until?.seconds ?? 0n) - (req.since?.seconds ?? 0n) });
          if (req.scopePrn === 'denied') throw usageError(Code.PermissionDenied, 'insufficient-permissions');
          return {};
        },
      },
    });
  });

  afterAll(async () => {
    await usage.close();
  });

  const probe = (scopePrn: string, caCertPem = tls.caCert): Promise<string> =>
    probeUsageReport({ baseUrl: usage.grpcUrl, caCertPem, bearer: 'tok-probe', scopePrn, now: new Date('2027-01-01T00:00:00Z') });

  it('answers Ok, and sends the bearer, the scope and a range of one day', async () => {
    expect(await probe('allowed')).toBe('Ok');
    expect(seen.at(-1)).toEqual({ scopePrn: 'allowed', seconds: 86_400n });
    expect(usage.calls.at(-1)?.authorization).toBe('Bearer tok-probe');
  });

  it('answers the name of the code of a refusal', async () => {
    expect(await probe('denied')).toBe('PermissionDenied');
  });

  // The control for the CA: with another certificate as the trust root, no call reaches the server.
  it('does not accept a server that its CA did not sign', async () => {
    const before = seen.length;
    // Connect gives the code Internal for a failed TLS handshake.
    expect(await probe('allowed', testTls().cert)).toBe('Internal');
    expect(seen).toHaveLength(before);
  });
});
