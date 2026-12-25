// SPDX-License-Identifier: Apache-2.0
//
// The four commands of the vendor keys (SMA-1019 spec § 5.3) against the fake IAM with the stateful
// ModelService, which has the rules of the real IAM. A command takes no mayI: IAM decides.
import { inspect } from 'node:util';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi, type MockInstance } from 'vitest';
import { Code, ConnectError } from '@connectrpc/connect';
import { organizationPrn } from '@paigasus/console-core';
import { denial, iamError, modelWorldHandlers, startFakeIam, type FakeIam, type FakeIamHandlers, type ModelWorldSeed } from '@paigasus/console-core/testing';
import { ErrorReason } from '@paigasus/sdk/errors/types';
import { disposeTransports } from '@paigasus/sdk/iam';
import { ModelProvider, ModelState } from '@paigasus/sdk/iam/types';
import { addKey, deleteKey, replaceKey, setKeyState, addKeyForm, keyFormFailure, replaceKeyForm, deleteKeyForm, keyStateForm } from '../../app/(console)/models/key-commands';
import { IDS, callsSince, clientsFor } from './support';

const ORG = organizationPrn(IDS.orgA);
const SECRET = 'sk-LEAKMARK-123456';

const id = (n: number): string => `0190a1f0-0000-7000-8000-${String(n).padStart(12, '0')}`;
const KEY = id(1);
const URL_KEY = id(2);
const MODEL = id(11);

const SEED: ModelWorldSeed = {
  credentials: [
    { id: KEY, scopePrn: ORG, name: 'anthropic-main', provider: ModelProvider.ANTHROPIC },
    { id: URL_KEY, scopePrn: ORG, name: 'local', provider: ModelProvider.OPENAI_COMPATIBLE, baseUrl: 'https://llm.example.test', state: ModelState.DISABLED },
  ],
  models: [{ id: MODEL, scopePrn: ORG, name: 'claude-main', credentialId: KEY, vendorModel: 'vendor-a' }],
};

let iam: FakeIam;
let world: ReturnType<typeof modelWorldHandlers>;
let captured: string[];
let spies: MockInstance[];

beforeAll(async () => {
  iam = await startFakeIam();
});

afterAll(async () => {
  disposeTransports();
  await iam.close();
});

beforeEach(() => {
  captured = [];
  const keep = (...parts: unknown[]): boolean => {
    captured.push(parts.map(printed).join(' '));
    return true;
  };
  spies = [
    vi.spyOn(process.stdout, 'write').mockImplementation(keep),
    vi.spyOn(process.stderr, 'write').mockImplementation(keep),
    ...(['log', 'info', 'warn', 'error', 'debug'] as const).map((level) => vi.spyOn(console, level).mockImplementation(keep)),
  ];
  script();
});

afterEach(() => {
  for (const spy of spies) spy.mockRestore();
});

/** All of a logged value: `String` would print an object as "[object Object]" and hide a key in it. */
function printed(part: unknown): string {
  if (typeof part === 'string') return part;
  if (part instanceof Uint8Array) return Buffer.from(part).toString('utf8');
  return inspect(part, { depth: Infinity, maxStringLength: Infinity, maxArrayLength: Infinity, breakLength: Infinity });
}

/** A new world, with `overrides` in place of some methods. */
function script(overrides: FakeIamHandlers = {}): void {
  world = modelWorldHandlers(SEED);
  iam.setHandlers({ ...world, ...overrides });
}

const deps = () => ({ models: clientsFor(iam).models });

/** No result and no captured line holds the clear key. */
function noLeak(result: unknown): void {
  expect(JSON.stringify(result)).not.toContain('LEAKMARK');
  expect(captured.join('\n')).not.toContain('LEAKMARK');
}

const addInput = (over: Record<string, string> = {}) => addKeyForm.parse({ scopePrn: ORG, name: 'openai-main', provider: 'openai', baseUrl: '', secret: SECRET, ...over });
const replaceInput = (over: Record<string, string> = {}) =>
  replaceKeyForm.parse({
    scopePrn: ORG,
    keyId: over['name'] === 'anthropic-main' ? KEY : URL_KEY,
    name: 'local',
    provider: 'openai-compatible',
    baseUrl: 'https://llm.example.test/',
    secret: SECRET,
    ...over,
  });

/** IAM's answer to a write of a key with a name that another admin took after the read. */
function listEmptyOnce(): void {
  let first = true;
  const list = modelWorldHandlers(SEED)['models.listModelCredentials']!;
  script({
    'models.listModelCredentials': (req, call) => {
      if (first) {
        first = false;
        return { credentials: [] };
      }
      return list(req, call);
    },
  });
}

describe('the form schemas', () => {
  it('trims the spaces and line ends around a pasted key', () => {
    expect(addInput({ secret: `  ${SECRET}\r\n` }).secret).toBe(SECRET);
    expect(replaceInput({ secret: `\t${SECRET}\n` }).secret).toBe(SECRET);
  });

  it('refuses an empty key, an unknown provider and an unknown state', () => {
    const base = { scopePrn: ORG, name: 'a', provider: 'openai', baseUrl: '', secret: ' \n' };
    expect(addKeyForm.safeParse(base).success).toBe(false);
    expect(addKeyForm.safeParse({ ...base, secret: 'x', provider: 'other' }).success).toBe(false);
    expect(keyStateForm.safeParse({ scopePrn: ORG, keyId: KEY, state: 'gone' }).success).toBe(false);
  });
});

describe('keyFormFailure', () => {
  const values = { scopePrn: ORG, name: 'main', provider: 'openai', baseUrl: '', secret: SECRET };

  it.each([
    ['a key of only spaces', { secret: '   ' }, ErrorReason.MODEL_FIELD_INVALID, 'secret'],
    ['a key that is too long', { secret: `sk-LEAKMARK-${'0'.repeat(70_000)}` }, ErrorReason.MODEL_SECRET_TOO_LARGE, 'secret'],
    ['a name of only spaces', { name: '   ' }, ErrorReason.MODEL_NAME_INVALID, 'name'],
    ['a base URL that is too long', { baseUrl: `https://${'a'.repeat(5000)}` }, ErrorReason.MODEL_BASE_URL_INVALID, 'base_url'],
  ])('marks the field of %s, without the key', (_label, over, reason, field) => {
    const parsed = addKeyForm.safeParse({ ...values, ...over });
    expect(parsed.success).toBe(false);
    if (parsed.success) return;
    const failure = keyFormFailure(parsed.error);
    expect(failure).toMatchObject({ ok: false, error: { presentation: 'invalid-input', reason, metadata: { field } } });
    noLeak(failure);
  });

  it('gives the general text for a field with no input', () => {
    const parsed = addKeyForm.safeParse({ ...values, scopePrn: '' });
    if (parsed.success) throw new Error('expected a refusal');
    expect(keyFormFailure(parsed.error)).toMatchObject({ ok: false, error: { presentation: 'invalid-input', reason: null } });
  });
});

describe('addKey', () => {
  it('stores one active key, with no base URL for an empty field', async () => {
    const calls = callsSince(iam);
    const result = await addKey(deps(), addInput({ secret: ` ${SECRET}\n` }));
    const put = calls('models.putModelCredential');
    expect(put).toHaveLength(1);
    expect((put[0]?.request as { baseUrl?: string }).baseUrl).toBeUndefined();
    expect(put[0]?.request).toMatchObject({ name: 'openai-main', provider: ModelProvider.OPENAI, state: ModelState.ACTIVE });
    expect(result).toMatchObject({ ok: true, active: true });
    if (result?.ok !== true) throw new Error('expected a saved key');
    // The id is that of the stored key, and the fake got the trimmed clear key.
    expect(world.secrets.get(result.keyId)).toBe(SECRET);
    noLeak(result);
  });

  it('takes the state from the answer of IAM', async () => {
    const put = modelWorldHandlers(SEED)['models.putModelCredential']!;
    script({
      'models.putModelCredential': async (req, call) => {
        const answer = (await put(req, call)) as { credential: object; created: boolean };
        return { ...answer, credential: { ...answer.credential, state: ModelState.DISABLED } };
      },
    });
    expect(await addKey(deps(), addInput())).toMatchObject({ ok: true, active: false });
  });

  it('refuses a name that exists, without regard to case, with no write', async () => {
    const calls = callsSince(iam);
    const result = await addKey(deps(), addInput({ name: 'Anthropic-Main' }));
    expect(calls('models.listModelCredentials')).toHaveLength(1);
    expect(calls('models.putModelCredential')).toHaveLength(0);
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.MODEL_DUPLICATE_NAME, metadata: { field: 'name' } } });
    noLeak(result);
  });

  it('gives the same reason when a second admin added the name after the read', async () => {
    listEmptyOnce();
    const calls = callsSince(iam);
    const result = await addKey(deps(), addInput({ name: 'anthropic-main' }));
    expect(calls('models.putModelCredential')).toHaveLength(1);
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.MODEL_DUPLICATE_NAME, metadata: { field: 'name' } } });
    noLeak(result);
  });

  it('keeps the field error when the key itself is not valid', async () => {
    // A control character in the middle: the trim does not remove it.
    const result = await addKey(deps(), addInput({ secret: 'sk-LEAKMARK\u0007123456' }));
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.MODEL_FIELD_INVALID, metadata: { field: 'secret' } } });
    noLeak(result);
  });

  it('writes nothing when the list fails', async () => {
    script({
      'models.listModelCredentials': () => {
        throw denial();
      },
    });
    const calls = callsSince(iam);
    const result = await addKey(deps(), addInput());
    expect(calls('models.putModelCredential')).toHaveLength(0);
    expect(result).toMatchObject({ ok: false, error: { presentation: 'forbidden' } });
    expect(result).not.toHaveProperty('unknownResult', true);
    // The capture works: it holds the line that callIam logs for this failure.
    expect(captured.join('\n')).toContain('iam.call_failed');
    noLeak(result);
  });

  it.each([
    ['a name that IAM refuses', { name: 'no spaces' }, ErrorReason.MODEL_NAME_INVALID],
    ['a base URL that ends in /v1', { baseUrl: 'https://llm.example.test/v1' }, ErrorReason.MODEL_BASE_URL_INVALID],
    ['a key that is too long', { secret: `sk-LEAKMARK-${'0'.repeat(9000)}` }, ErrorReason.MODEL_SECRET_TOO_LARGE],
  ])('returns the error of IAM for %s, without the key', async (_label, over, reason) => {
    const result = await addKey(deps(), addInput(over));
    expect(result).toMatchObject({ ok: false, error: { reason } });
    expect(result).not.toHaveProperty('unknownResult', true);
    noLeak(result);
  });

  it('drops a message of IAM, so an answer that repeats the key never leaves the server', async () => {
    script({
      'models.putModelCredential': () => {
        throw iamError(Code.InvalidArgument, 'model-field-invalid', `bad value ${SECRET}`, undefined, { field: 'vendor', echo: SECRET });
      },
    });
    const result = await addKey(deps(), addInput());
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.MODEL_FIELD_INVALID, metadata: { field: 'vendor' } } });
    noLeak(result);
  });

  it.each([
    ['a lost connection', Code.Unavailable],
    ['a timeout', Code.DeadlineExceeded],
  ])('marks %s after the write as an unknown result', async (_label, code) => {
    script({
      'models.putModelCredential': () => {
        throw new ConnectError(`lost ${SECRET}`, code);
      },
    });
    const result = await addKey(deps(), addInput());
    expect(result).toMatchObject({ ok: false, unknownResult: true });
    noLeak(result);
  });
});

describe('replaceKey', () => {
  it('sends the provider and the base URL of the form, and keeps the state', async () => {
    const calls = callsSince(iam);
    const result = await replaceKey(deps(), replaceInput());
    const request = calls('models.replaceModelCredentialSecret')[0]?.request;
    expect(request).toMatchObject({ provider: ModelProvider.OPENAI_COMPATIBLE, baseUrl: 'https://llm.example.test/', clearBaseUrl: false });
    // "local" is disabled, and stays so.
    expect(result).toEqual({ ok: true, keyId: URL_KEY, active: false });
    expect(world.secrets.get(URL_KEY)).toBe(SECRET);
    noLeak(result);
  });

  it('clears a stored base URL for an empty field, and sends a changed provider', async () => {
    const calls = callsSince(iam);
    const result = await replaceKey(deps(), replaceInput({ provider: 'openai', baseUrl: '' }));
    const request = calls('models.replaceModelCredentialSecret')[0]?.request as { provider?: number; baseUrl?: string; clearBaseUrl: boolean };
    expect(request.provider).toBe(ModelProvider.OPENAI);
    expect(request.clearBaseUrl).toBe(true);
    expect(request.baseUrl).toBeUndefined();
    expect(result).toMatchObject({ ok: true });
    noLeak(result);
  });

  it('clears for an empty field also when the key has no base URL, and IAM accepts it', async () => {
    const calls = callsSince(iam);
    const result = await replaceKey(deps(), replaceInput({ name: 'anthropic-main', provider: 'anthropic', baseUrl: '' }));
    expect(calls('models.replaceModelCredentialSecret')[0]?.request).toMatchObject({ provider: ModelProvider.ANTHROPIC, clearBaseUrl: true });
    expect(result).toMatchObject({ ok: true });
  });

  it.each([
    ['a base URL', { baseUrl: 'https://other.example.test' }],
    ['a provider', { provider: ModelProvider.OPENAI }],
  ])('stores what the form submitted when another admin sets %s after the read', async (_label, change) => {
    script({
      'models.replaceModelCredentialSecret': async (req, call) => {
        const real = world['models.replaceModelCredentialSecret']!;
        await real({ ...req, secret: { ...req.secret!, source: { case: 'value', value: 'other-admin-value' } }, provider: undefined, baseUrl: undefined, clearBaseUrl: false, ...change }, call);
        return real(req, call);
      },
    });
    const result = await replaceKey(deps(), replaceInput({ name: 'anthropic-main', provider: 'anthropic', baseUrl: '' }));
    expect(result).toMatchObject({ ok: true });
    const stored = (await deps().models.listModelCredentials({ scopePrn: ORG })).credentials.find((key) => key.id === KEY);
    expect(stored?.provider).toBe(ModelProvider.ANTHROPIC);
    expect(stored?.baseUrl).toBeUndefined();
    expect(world.secrets.get(KEY)).toBe(SECRET);
  });

  it('refuses a key that another admin deleted and added again, with no write', async () => {
    const calls = callsSince(iam);
    const result = await replaceKey(deps(), { ...replaceInput(), keyId: id(99) });
    expect(calls('models.replaceModelCredentialSecret')).toHaveLength(0);
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.MODEL_CREDENTIAL_NOT_FOUND } });
    noLeak(result);
  });

  it('says that a key that went away does not exist, with no write', async () => {
    const calls = callsSince(iam);
    const result = await replaceKey(deps(), replaceInput({ name: 'gone' }));
    expect(calls('models.replaceModelCredentialSecret')).toHaveLength(0);
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.MODEL_CREDENTIAL_NOT_FOUND } });
    noLeak(result);
  });

  it('returns the error of IAM without the key, and marks an internal error as unknown', async () => {
    const refused = await replaceKey(deps(), replaceInput({ baseUrl: 'https://llm.example.test/v1' }));
    expect(refused).toMatchObject({ ok: false, error: { reason: ErrorReason.MODEL_BASE_URL_INVALID, metadata: { field: 'base_url' } } });
    noLeak(refused);
    script({
      'models.replaceModelCredentialSecret': () => {
        throw iamError(Code.Internal, 'internal', 'broken');
      },
    });
    const lost = await replaceKey(deps(), replaceInput());
    expect(lost).toMatchObject({ ok: false, unknownResult: true, error: { reason: ErrorReason.INTERNAL } });
    noLeak(lost);
  });
});

describe('setKeyState', () => {
  it('sends the id, name, provider and base URL of the stored record, and no key', async () => {
    const calls = callsSince(iam);
    const result = await setKeyState(deps(), { scopePrn: ORG, keyId: URL_KEY, state: 'active' });
    const request = calls('models.putModelCredential')[0]?.request as { secret?: unknown };
    expect(request).toMatchObject({ id: URL_KEY, name: 'local', provider: ModelProvider.OPENAI_COMPATIBLE, baseUrl: 'https://llm.example.test/', state: ModelState.ACTIVE });
    expect(request.secret).toBeUndefined();
    expect(result).toEqual({ ok: true });
  });

  const baseUrlRefusal = () => iamError(Code.InvalidArgument, 'model-base-url-invalid', 'changed', undefined, { field: 'base_url' });

  it('reads and writes one more time after a base URL refusal', async () => {
    const put = modelWorldHandlers(SEED)['models.putModelCredential']!;
    let writes = 0;
    script({
      'models.putModelCredential': (req, call) => {
        writes += 1;
        if (writes === 1) throw baseUrlRefusal();
        return put(req, call);
      },
    });
    const calls = callsSince(iam);
    expect(await setKeyState(deps(), { scopePrn: ORG, keyId: KEY, state: 'disabled' })).toEqual({ ok: true });
    expect(calls('models.listModelCredentials')).toHaveLength(2);
    expect(calls('models.putModelCredential')).toHaveLength(2);
  });

  it('does not try a third time', async () => {
    script({
      'models.putModelCredential': () => {
        throw baseUrlRefusal();
      },
    });
    const calls = callsSince(iam);
    const result = await setKeyState(deps(), { scopePrn: ORG, keyId: KEY, state: 'disabled' });
    expect(calls('models.putModelCredential')).toHaveLength(2);
    expect(result).toMatchObject({ ok: false, changedElsewhere: true, error: { reason: ErrorReason.MODEL_BASE_URL_INVALID } });
  });

  it('says that a key that went away does not exist, with no write', async () => {
    const calls = callsSince(iam);
    const result = await setKeyState(deps(), { scopePrn: ORG, keyId: id(99), state: 'active' });
    expect(calls('models.putModelCredential')).toHaveLength(0);
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.MODEL_CREDENTIAL_NOT_FOUND } });
  });
});

describe('deleteKey', () => {
  const input = (name: string, keyId: string) => deleteKeyForm.parse({ scopePrn: ORG, name, keyId });

  it('gives the model names of a key in use', async () => {
    const result = await deleteKey(deps(), input('anthropic-main', KEY));
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.MODEL_CREDENTIAL_IN_USE, metadata: { models: 'claude-main' } } });
  });

  it('deletes a key, and a key that is already gone is a success', async () => {
    expect(await deleteKey(deps(), input('local', URL_KEY))).toEqual({ ok: true });
    expect(await deleteKey(deps(), input('local', URL_KEY))).toEqual({ ok: true });
  });

  it.each([
    ['another key has the name now', 'local', id(99)],
    ['the key has another name now', 'old-name', URL_KEY],
  ])('refuses when %s, with no delete', async (_label, name, keyId) => {
    const calls = callsSince(iam);
    const result = await deleteKey(deps(), input(name, keyId));
    expect(calls('models.deleteModelCredential')).toHaveLength(0);
    expect(result).toMatchObject({ ok: false, error: { reason: ErrorReason.MODEL_CREDENTIAL_NOT_FOUND } });
  });
});
