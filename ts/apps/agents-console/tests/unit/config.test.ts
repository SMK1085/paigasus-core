// SPDX-License-Identifier: Apache-2.0
//
// lib/config.ts. defineRuntimeConfig memoizes a SUCCESSFUL parse for the life of the module, so each
// case imports a fresh copy after vi.resetModules().
import { afterEach, describe, expect, it, vi } from 'vitest';
import { testTls } from '@paigasus/console-core/testing';
import { stubConsoleEnv } from '../support/env';

async function load(overrides: Record<string, string | undefined> = {}) {
  vi.resetModules();
  stubConsoleEnv(overrides);
  return import('../../lib/config');
}

/** The message of the error that a parse of this environment throws, or '' when it succeeds. */
async function parseError(overrides: Record<string, string | undefined>): Promise<string> {
  const { getRuntimeConfig } = await load(overrides);
  try {
    getRuntimeConfig();
  } catch (err) {
    return err instanceof Error ? err.message : String(err);
  }
  return '';
}

afterEach(() => {
  vi.unstubAllEnvs();
});

describe('getRuntimeConfig', () => {
  it('parses a complete environment', async () => {
    const { getRuntimeConfig } = await load();
    const config = getRuntimeConfig();
    expect(config.PAIGASUS_SERVICES['iam']).toBe('http://iam.internal:8080');
    expect(config.PAIGASUS_SERVICES['agents']).toBe('http://agent-host.internal:8086');
    expect(config.PAIGASUS_OIDC_ISSUER).toBe('https://idp.example.test');
  });

  describe.each(['PAIGASUS_IAM_GRPC_URL', 'PAIGASUS_AGENTS_GRPC_URL'] as const)('%s', (key) => {
    it('is canonicalized', async () => {
      const { getRuntimeConfig } = await load({ [key]: 'http://host.internal:9090/' });
      expect(getRuntimeConfig()[key]).toBe('http://host.internal:9090');
    });

    it('is required, and the error names the key', async () => {
      expect(await parseError({ [key]: undefined })).toContain(key);
    });

    // 'not a url' is the value that reaches the `URL.canParse` branch. 'host.internal:9090' does
    // not: it IS a URL, with the scheme `host.internal:`, so the scheme rule refuses it.
    it.each([
      ['no URL', 'not a url'],
      ['a non-http scheme', 'grpc://host.internal:9090'],
      ['credentials', 'http://user:pass@host.internal:9090'],
      ['a query', 'http://host.internal:9090?x=1'],
      ['a fragment', 'http://host.internal:9090#x'],
    ])('refuses %s, and the error does not show the value', async (_label, value) => {
      const message = await parseError({ [key]: value });
      expect(message).toContain(key);
      expect(message).not.toContain(value);
    });
  });

  it('refuses a PAIGASUS_SERVICES map with no agents entry, and names the key and the service', async () => {
    const message = await parseError({ PAIGASUS_SERVICES: '{"iam":"http://iam.internal:8080"}' });
    expect(message).toMatch(/PAIGASUS_SERVICES\S*agents/);
  });

  it('refuses a PAIGASUS_SERVICES map with no iam entry, and names the key and the service', async () => {
    const message = await parseError({ PAIGASUS_SERVICES: '{"agents":"http://agent-host.internal:8086"}' });
    expect(message).toMatch(/PAIGASUS_SERVICES\S*iam/);
  });

  it('reports BOTH missing entries, not only the first', async () => {
    const message = await parseError({ PAIGASUS_SERVICES: '{}' });
    expect(message).toMatch(/PAIGASUS_SERVICES\S*iam/);
    expect(message).toMatch(/PAIGASUS_SERVICES\S*agents/);
  });

  it('accepts a map that also has the optional gateway entry', async () => {
    const { getRuntimeConfig } = await load({
      PAIGASUS_SERVICES: '{"iam":"http://iam.internal:8080","gateway":"http://gateway.internal:8080","agents":"http://agent-host.internal:8086"}',
    });
    expect(getRuntimeConfig().PAIGASUS_SERVICES['gateway']).toBe('http://gateway.internal:8080');
  });

  it('keeps the service-map rules of @paigasus/discovery', async () => {
    const services = '{"iam":"http://iam.internal:8080","agents":"http://agent-host.internal:8086","unknown":"http://x.internal"}';
    expect(await parseError({ PAIGASUS_SERVICES: services })).toContain('PAIGASUS_SERVICES');
  });

  it('puts only the zone and the zone map into the public config', async () => {
    const { getPublicConfig } = await load();
    expect(getPublicConfig()).toEqual({ zone: 'agents', zones: { agents: '/agents' } });
  });
});

describe('PAIGASUS_IAM_GRPC_CA_PATH', () => {
  it('parses an unset variable to undefined', async () => {
    const { getRuntimeConfig } = await load({ PAIGASUS_IAM_GRPC_CA_PATH: undefined });
    expect(getRuntimeConfig().PAIGASUS_IAM_GRPC_CA_PATH).toBeUndefined();
  });

  it('reads the CA file into the config', async () => {
    const { certPath, cert } = testTls();
    const { getRuntimeConfig } = await load({ PAIGASUS_IAM_GRPC_URL: 'https://iam.internal:9090', PAIGASUS_IAM_GRPC_CA_PATH: certPath });
    expect(getRuntimeConfig().PAIGASUS_IAM_GRPC_CA_PATH).toStrictEqual({ path: certPath, pem: cert });
  });

  it.each([
    ['the empty value', ''],
    ['a file that does not exist', '/no/such/iam-ca.pem'],
  ])('fails the parse for %s, and names the variable', async (_label, value) => {
    const { getRuntimeConfig } = await load({ PAIGASUS_IAM_GRPC_CA_PATH: value });
    expect(() => getRuntimeConfig()).toThrow(/PAIGASUS_IAM_GRPC_CA_PATH/);
  });
});

describe('PAIGASUS_AGENTS_GRPC_CA_PATH', () => {
  it('parses an unset variable to undefined', async () => {
    const { getRuntimeConfig } = await load({ PAIGASUS_AGENTS_GRPC_CA_PATH: undefined });
    expect(getRuntimeConfig().PAIGASUS_AGENTS_GRPC_CA_PATH).toBeUndefined();
  });

  it('reads the CA file into the config', async () => {
    const { certPath, cert } = testTls();
    const { getRuntimeConfig } = await load({ PAIGASUS_AGENTS_GRPC_URL: 'https://agent-host.internal:9096', PAIGASUS_AGENTS_GRPC_CA_PATH: certPath });
    expect(getRuntimeConfig().PAIGASUS_AGENTS_GRPC_CA_PATH).toStrictEqual({ path: certPath, pem: cert });
    expect(getRuntimeConfig().PAIGASUS_IAM_GRPC_CA_PATH).toBeUndefined();
  });

  it.each([
    ['the empty value', ''],
    ['a file that does not exist', '/no/such/agents-ca.pem'],
  ])('fails the parse for %s, and names the variable', async (_label, value) => {
    const { getRuntimeConfig } = await load({ PAIGASUS_AGENTS_GRPC_CA_PATH: value });
    expect(() => getRuntimeConfig()).toThrow(/PAIGASUS_AGENTS_GRPC_CA_PATH/);
  });
});

describe('the import graph', () => {
  // GET /agents/healthz reads this file. The main entry of @paigasus/console-core loads the wasm of the
  // kernel, so an import of it here makes the health route fail when the kernel does. The image
  // smoke (ci/images/run.sh, the kernel control row) proves the same on the built image.
  it('does not reach the main entry of @paigasus/console-core', async () => {
    vi.doMock('@paigasus/console-core', () => {
      throw new Error('lib/config.ts loaded the main entry of @paigasus/console-core');
    });
    try {
      const { getRuntimeConfig } = await load({});
      expect(getRuntimeConfig().PAIGASUS_IAM_GRPC_CA_PATH).toBeUndefined();
    } finally {
      vi.doUnmock('@paigasus/console-core');
    }
  });
});
