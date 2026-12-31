// SPDX-License-Identifier: Apache-2.0
//
// lib/config.ts (spec § 4.1, § 9.2). defineRuntimeConfig memoizes a SUCCESSFUL parse for the life
// of the module, so each case imports a fresh copy after vi.resetModules().
import { afterEach, describe, expect, it, vi } from 'vitest';
import { testTls } from '@paigasus/console-core/testing';
import { stubConsoleEnv } from '../support/env';

async function load(overrides: Record<string, string | undefined>) {
  vi.resetModules();
  stubConsoleEnv(overrides);
  return import('../../lib/config');
}

afterEach(() => {
  vi.unstubAllEnvs();
});

describe('getRuntimeConfig', () => {
  it('parses a complete environment and canonicalizes the IAM gRPC address', async () => {
    const { getRuntimeConfig } = await load({ PAIGASUS_IAM_GRPC_URL: 'http://iam.internal:9090/' });
    const config = getRuntimeConfig();
    expect(config.PAIGASUS_IAM_GRPC_URL).toBe('http://iam.internal:9090');
    expect(config.PAIGASUS_SERVICES['iam']).toBe('http://iam.internal:8080');
    expect(config.PAIGASUS_SERVICES['gateway']).toBe('http://gateway.internal:8080');
    expect(config.PAIGASUS_OIDC_ISSUER).toBe('https://idp.example.test');
  });

  // 'not a url' is the value that reaches the `URL.canParse` branch. 'iam.internal:9090' does not:
  // it IS a URL, with the scheme `iam.internal:` (MEASURED), so the scheme rule refuses it instead.
  // Without the canParse guard, `new URL('not a url')` throws a TypeError ("Invalid URL") out of
  // the zod parse (MEASURED, zod 4.5.4). It names no key, so this case fails its first assertion.
  it.each([
    ['not a URL', 'not a url'],
    ['a non-http scheme', 'grpc://iam.internal:9090'],
    ['credentials', 'http://user:pass@iam.internal:9090'],
    ['a query', 'http://iam.internal:9090?x=1'],
    ['a fragment', 'http://iam.internal:9090#x'],
  ])('refuses PAIGASUS_IAM_GRPC_URL with %s, and never echoes the value', async (_label, value) => {
    const { getRuntimeConfig } = await load({ PAIGASUS_IAM_GRPC_URL: value });
    let message = '';
    try {
      getRuntimeConfig();
    } catch (err) {
      message = err instanceof Error ? err.message : String(err);
    }
    expect(message).toMatch(/PAIGASUS_IAM_GRPC_URL/);
    expect(message).not.toContain(value);
  });

  it('parses an unset PAIGASUS_AGENTS_GRPC_URL to undefined', async () => {
    const { getRuntimeConfig } = await load({ PAIGASUS_AGENTS_GRPC_URL: undefined });
    expect(getRuntimeConfig().PAIGASUS_AGENTS_GRPC_URL).toBeUndefined();
  });

  it('canonicalizes PAIGASUS_AGENTS_GRPC_URL', async () => {
    const { getRuntimeConfig } = await load({ PAIGASUS_AGENTS_GRPC_URL: 'http://agent-host:9096/' });
    expect(getRuntimeConfig().PAIGASUS_AGENTS_GRPC_URL).toBe('http://agent-host:9096');
  });

  it.each([
    ['a non-http scheme', 'ftp://agent-host:9096'],
    ['credentials', 'http://u:p@agent-host:9096'],
  ])('refuses PAIGASUS_AGENTS_GRPC_URL with %s, and never echoes the value', async (_label, value) => {
    const { getRuntimeConfig } = await load({ PAIGASUS_AGENTS_GRPC_URL: value });
    let message = '';
    try {
      getRuntimeConfig();
    } catch (err) {
      message = err instanceof Error ? err.message : String(err);
    }
    expect(message).toMatch(/PAIGASUS_AGENTS_GRPC_URL/);
    expect(message).not.toContain(value);
  });

  it('refuses a missing PAIGASUS_IAM_GRPC_URL', async () => {
    const { getRuntimeConfig } = await load({ PAIGASUS_IAM_GRPC_URL: undefined });
    expect(() => getRuntimeConfig()).toThrow(/PAIGASUS_IAM_GRPC_URL/);
  });

  it('rejects a PAIGASUS_SERVICES map with no gateway entry', async () => {
    const { getRuntimeConfig } = await load({ PAIGASUS_SERVICES: '{"iam":"http://iam.internal:8080"}' });
    expect(() => getRuntimeConfig()).toThrow(/gateway/);
  });

  it('rejects a PAIGASUS_SERVICES map with no iam entry', async () => {
    const { getRuntimeConfig } = await load({ PAIGASUS_SERVICES: '{"gateway":"http://gateway.internal:8080"}' });
    expect(() => getRuntimeConfig()).toThrow(/iam/);
  });

  it('reports BOTH missing entries, not only the first', async () => {
    // An empty map, not one with an unrecognized key: discovery's own transform rejects an
    // unknown service name ("other") before this app's refine ever runs (MEASURED — chaining a
    // superRefine onto a ZodEffects transform never fires once that transform has already added
    // an issue and returned z.NEVER), so an unrecognized-key input can only ever report ONE
    // problem. An empty map is a real deployment mistake that is missing both entries and reaches
    // this app's completeness check cleanly.
    const { getRuntimeConfig } = await load({ PAIGASUS_SERVICES: '{}' });
    let message = '';
    try {
      getRuntimeConfig();
    } catch (error) {
      message = String(error);
    }
    expect(message).toMatch(/iam/);
    expect(message).toMatch(/gateway/);
  });

  it('accepts a map with both entries', async () => {
    const { getRuntimeConfig } = await load({});
    expect(getRuntimeConfig().PAIGASUS_SERVICES).toHaveProperty('gateway');
  });

  it('still applies discovery’s own service-map rules', async () => {
    const { getRuntimeConfig } = await load({ PAIGASUS_SERVICES: '{"iam":"http://iam.internal:8080","gateway":"http://gateway.internal:8080","unknown":"http://x.internal"}' });
    expect(() => getRuntimeConfig()).toThrow(/PAIGASUS_SERVICES/);
  });

  it('projects only the zone and the zone map into the public config', async () => {
    const { getPublicConfig } = await load({});
    expect(getPublicConfig()).toEqual({ zone: 'gateway', zones: { gateway: '/gateway' } });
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

describe('PAIGASUS_GATEWAY_GRPC_URL (SMA-1149)', () => {
  it('parses an unset variable to undefined', async () => {
    const { getRuntimeConfig } = await load({ PAIGASUS_GATEWAY_GRPC_URL: undefined });
    expect(getRuntimeConfig().PAIGASUS_GATEWAY_GRPC_URL).toBeUndefined();
  });

  it('canonicalizes the address', async () => {
    const { getRuntimeConfig } = await load({ PAIGASUS_GATEWAY_GRPC_URL: 'http://gateway.internal:8089/' });
    expect(getRuntimeConfig().PAIGASUS_GATEWAY_GRPC_URL).toBe('http://gateway.internal:8089');
  });

  it.each([
    ['a non-http scheme', 'ftp://gateway.internal:8089'],
    ['credentials', 'http://u:p@gateway.internal:8089'],
  ])('refuses %s, and never echoes the value', async (_label, value) => {
    const { getRuntimeConfig } = await load({ PAIGASUS_GATEWAY_GRPC_URL: value });
    let message = '';
    try {
      getRuntimeConfig();
    } catch (err) {
      message = err instanceof Error ? err.message : String(err);
    }
    expect(message).toMatch(/PAIGASUS_GATEWAY_GRPC_URL/);
    expect(message).not.toContain(value);
  });
});

describe('PAIGASUS_GATEWAY_GRPC_CA_PATH', () => {
  it('parses an unset variable to undefined', async () => {
    const { getRuntimeConfig } = await load({ PAIGASUS_GATEWAY_GRPC_CA_PATH: undefined });
    expect(getRuntimeConfig().PAIGASUS_GATEWAY_GRPC_CA_PATH).toBeUndefined();
  });

  it('reads the CA file into the config', async () => {
    const { certPath, cert } = testTls();
    const { getRuntimeConfig } = await load({ PAIGASUS_GATEWAY_GRPC_URL: 'https://gateway.internal:8089', PAIGASUS_GATEWAY_GRPC_CA_PATH: certPath });
    expect(getRuntimeConfig().PAIGASUS_GATEWAY_GRPC_CA_PATH).toStrictEqual({ path: certPath, pem: cert });
    expect(getRuntimeConfig().PAIGASUS_IAM_GRPC_CA_PATH).toBeUndefined();
  });

  it.each([
    ['the empty value', ''],
    ['a file that does not exist', '/no/such/gateway-ca.pem'],
  ])('fails the parse for %s, and names the variable', async (_label, value) => {
    const { getRuntimeConfig } = await load({ PAIGASUS_GATEWAY_GRPC_CA_PATH: value });
    expect(() => getRuntimeConfig()).toThrow(/PAIGASUS_GATEWAY_GRPC_CA_PATH/);
  });
});

describe('the import graph', () => {
  // GET /gateway/healthz reads this file. The main entry of @paigasus/console-core loads the wasm of the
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
