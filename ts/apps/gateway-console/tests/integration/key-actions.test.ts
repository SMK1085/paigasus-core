// SPDX-License-Identifier: Apache-2.0
//
// The vendor key actions (SMA-1019 spec § 5.3): the session, the form check, and the refresh of the
// settings pages. The rules of the commands are in key-commands.test.ts.
import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { organizationPrn } from '@paigasus/console-core';
import { modelWorldHandlers } from '@paigasus/console-core/testing';
import { ErrorReason } from '@paigasus/sdk/errors/types';
import { addKeyAction, deleteKeyAction, replaceKeyAction } from '../../app/(console)/models/actions';
import { revalidatedPaths } from '../support/next-cache';
import { IDS, installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

const ORG = organizationPrn(IDS.orgA);
let env: IntegrationEnv;

beforeAll(async () => {
  env = await startIntegrationEnv();
});

afterAll(async () => {
  await stopIntegrationEnv(env);
});

beforeEach(() => {
  env.iam.setHandlers(modelWorldHandlers({}));
});

function form(values: Record<string, string>): FormData {
  const data = new FormData();
  for (const [name, value] of Object.entries(values)) data.set(name, value);
  return data;
}

const ADD = { scopePrn: ORG, name: 'main', provider: 'anthropic', baseUrl: '', secret: 'sk-LEAKMARK-123456' };

describe('the vendor key actions', () => {
  it('saves a key, refreshes the settings pages and returns no key', async () => {
    await installSession();
    const result = await addKeyAction(null, form(ADD));
    expect(result).toMatchObject({ ok: true, active: true });
    expect(JSON.stringify(result)).not.toContain('LEAKMARK');
    expect(revalidatedPaths).toEqual([{ path: '/orgs', type: 'layout' }]);
  });

  it('refuses a form with no key, with no refresh', async () => {
    await installSession();
    const result = await addKeyAction(null, form({ ...ADD, secret: '  ' }));
    expect(result).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(revalidatedPaths).toEqual([]);
  });

  it('returns no key when another field is not valid', async () => {
    await installSession();
    const result = await addKeyAction(null, form({ ...ADD, provider: 'other' }));
    expect(result).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(JSON.stringify(result)).not.toContain('LEAKMARK');
  });

  it.each([
    ['add', addKeyAction, {}],
    ['replace', replaceKeyAction, { keyId: 'k-1' }],
  ])('says at the key field that the key is too long (%s), without the value', async (_label, action, more) => {
    await installSession();
    const result = await action(null, form({ ...ADD, ...more, secret: `sk-LEAKMARK-${'0'.repeat(65_536)}` }));
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.MODEL_SECRET_TOO_LARGE, metadata: { field: 'secret' } } });
    expect(JSON.stringify(result)).not.toContain('LEAKMARK');
    expect(revalidatedPaths).toEqual([]);
  });

  it('answers relogin with no session, with no refresh', async () => {
    const result = await deleteKeyAction(null, form({ scopePrn: ORG, name: 'main', keyId: 'k-1' }));
    expect(result).toMatchObject({ ok: false, error: { presentation: 'relogin' } });
    expect(revalidatedPaths).toEqual([]);
  });
});
