// SPDX-License-Identifier: Apache-2.0
//
// The commands of the vendor keys (SMA-1019 spec § 5.3). Pure and dependency-injected: the actions
// pass in the clients. They take NO mayI: IAM decides.
//
// THE CLEAR KEY. It goes from the form to the request of IAM, and nowhere else. No command logs a
// line, and callIam logs only the reason and the ids of a failed call. Each error that leaves a
// command goes through `failed`, which drops the message of the error and each metadata entry but
// `field` and `models`: an answer that repeats the request cannot reach the browser.
import 'server-only';
import { z } from 'zod';
import { callIam, nameField, neverReachedIam, prnField, resultUnknown, type IamClients, type IamResult } from '@paigasus/console-core';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors/types';
import { ModelProvider, ModelState } from '@paigasus/sdk/iam/types';
import type { KeyChangeState, KeyFailure, KeySaveState } from './view';

type Models = IamClients['models'];
type StoredKey = Awaited<ReturnType<Models['listModelCredentials']>>['credentials'][number];

/** The names of ProviderName (view.ts) that a form can send, and their wire values. */
const PROVIDERS = { anthropic: ModelProvider.ANTHROPIC, openai: ModelProvider.OPENAI, 'openai-compatible': ModelProvider.OPENAI_COMPATIBLE } as const;

const providerField = z.enum(['anthropic', 'openai', 'openai-compatible']);
/** '' is "no base URL". IAM checks the syntax and the length. */
const baseUrlField = z.string().trim().max(4096);
/** The trim removes the spaces and line ends around a pasted key. IAM checks the size. */
const secretField = z.string().trim().min(1).max(65_536);

export const addKeyForm = z.object({ scopePrn: prnField, name: nameField, provider: providerField, baseUrl: baseUrlField, secret: secretField });
export const replaceKeyForm = addKeyForm;
export const keyStateForm = z.object({ scopePrn: prnField, keyId: z.string().trim().min(1).max(128), state: z.enum(['active', 'disabled']) });
export const deleteKeyForm = z.object({ scopePrn: prnField, name: nameField });

export type AddKeyInput = z.infer<typeof addKeyForm>;
export type ReplaceKeyInput = z.infer<typeof replaceKeyForm>;
export type KeyStateInput = z.infer<typeof keyStateForm>;
export type DeleteKeyInput = z.infer<typeof deleteKeyForm>;

function failed(error: PaigasusError, unknownResult = false): KeyFailure {
  const { field, models } = error.metadata;
  const safe: PaigasusError = {
    ...error,
    message: 'The request failed.',
    metadata: { ...(field !== undefined && { field }), ...(models !== undefined && { models }) },
  };
  return unknownResult ? { ok: false, error: safe, unknownResult: true } : { ok: false, error: safe };
}

/** The failure of a WRITE: the answer can be lost after IAM did the change. */
const writeFailed = (error: PaigasusError): KeyFailure => failed(error, resultUnknown(error));

/** An answer that the console itself gives, with the reason that IAM would give. It made no write. */
function refused(reason: ErrorReason, presentation: PaigasusError['presentation'], metadata: Record<string, string> = {}): KeyFailure {
  const error = neverReachedIam({ presentation, message: 'The request failed.', transport: { kind: 'http', status: 409 } });
  return { ok: false, error: { ...error, reason, metadata } };
}

const duplicateName = (): KeyFailure => refused(ErrorReason.MODEL_DUPLICATE_NAME, 'conflict', { field: 'name' });
const keyNotFound = (): KeyFailure => refused(ErrorReason.MODEL_CREDENTIAL_NOT_FOUND, 'not-found');

async function storedKeys(models: Pick<Models, 'listModelCredentials'>, scopePrn: string): Promise<IamResult<readonly StoredKey[]>> {
  const listed = await callIam(() => models.listModelCredentials({ scopePrn }));
  return listed.ok ? { ok: true, value: listed.value.credentials } : listed;
}

/** A key name compares without case in IAM. */
const named = (keys: readonly StoredKey[], name: string): StoredKey | undefined => keys.find((key) => key.name.toLowerCase() === name.toLowerCase());

/** IAM accepted a write and sent no record. That is version skew: the page cannot say what is stored. */
function noRecord(): KeyFailure {
  const error = neverReachedIam({ presentation: 'generic', message: 'The request failed.', transport: { kind: 'transport', cause: 'network' } });
  return { ok: false, error, unknownResult: true };
}

function saved(key: StoredKey | undefined): Exclude<KeySaveState, null> {
  return key === undefined ? noRecord() : { ok: true, keyId: key.id, active: key.state === ModelState.ACTIVE };
}

const secretOf = (value: string) => ({ source: { case: 'value' as const, value } });

/**
 * The list comes first: PutModelCredential on a name that exists answers with an error for the key
 * field, which is misleading. A second admin can add the name between the read and the write. So
 * after that error the command reads again, and a name that now exists gives the same answer.
 */
export async function addKey(deps: { readonly models: Pick<Models, 'listModelCredentials' | 'putModelCredential'> }, input: AddKeyInput): Promise<Exclude<KeySaveState, null>> {
  const before = await storedKeys(deps.models, input.scopePrn);
  if (!before.ok) return failed(before.error);
  if (named(before.value, input.name) !== undefined) return duplicateName();

  const put = await callIam(() =>
    deps.models.putModelCredential({
      scopePrn: input.scopePrn,
      name: input.name,
      provider: PROVIDERS[input.provider],
      ...(input.baseUrl !== '' && { baseUrl: input.baseUrl }),
      state: ModelState.ACTIVE,
      secret: secretOf(input.secret),
    }),
  );
  if (put.ok) return saved(put.value.credential);
  if (put.error.reason === ErrorReason.MODEL_FIELD_INVALID && put.error.metadata['field'] === 'secret') {
    const after = await storedKeys(deps.models, input.scopePrn);
    if (after.ok && named(after.value, input.name) !== undefined) return duplicateName();
  }
  return writeFailed(put.error);
}

/** A new key for a stored name. The state does not change. */
export async function replaceKey(deps: { readonly models: Pick<Models, 'listModelCredentials' | 'replaceModelCredentialSecret'> }, input: ReplaceKeyInput): Promise<Exclude<KeySaveState, null>> {
  const before = await storedKeys(deps.models, input.scopePrn);
  if (!before.ok) return failed(before.error);
  const stored = named(before.value, input.name);
  if (stored === undefined) return keyNotFound();

  const provider = PROVIDERS[input.provider];
  const replaced = await callIam(() =>
    deps.models.replaceModelCredentialSecret({
      scopePrn: input.scopePrn,
      name: stored.name,
      secret: secretOf(input.secret),
      ...(provider !== stored.provider && { provider }),
      ...(input.baseUrl !== '' && { baseUrl: input.baseUrl }),
      clearBaseUrl: input.baseUrl === '' && stored.baseUrl !== undefined,
    }),
  );
  return replaced.ok ? saved(replaced.value.credential) : writeFailed(replaced.error);
}

/**
 * Disable or enable. It sends the stored record again, with the new state and no key. IAM refuses a
 * changed provider or base URL here, so a second admin's change between the read and the write gives
 * `model-base-url-invalid`. Then the command reads and writes ONE more time.
 */
export async function setKeyState(deps: { readonly models: Pick<Models, 'listModelCredentials' | 'putModelCredential'> }, input: KeyStateInput): Promise<Exclude<KeyChangeState, null>> {
  const attempt = async (): Promise<Exclude<KeyChangeState, null>> => {
    const before = await storedKeys(deps.models, input.scopePrn);
    if (!before.ok) return failed(before.error);
    const stored = before.value.find((key) => key.id === input.keyId);
    if (stored === undefined) return keyNotFound();
    const put = await callIam(() =>
      deps.models.putModelCredential({
        scopePrn: input.scopePrn,
        id: stored.id,
        name: stored.name,
        provider: stored.provider,
        ...(stored.baseUrl !== undefined && { baseUrl: stored.baseUrl }),
        state: input.state === 'active' ? ModelState.ACTIVE : ModelState.DISABLED,
      }),
    );
    return put.ok ? { ok: true } : writeFailed(put.error);
  };
  const first = await attempt();
  if (first.ok || first.error.reason !== ErrorReason.MODEL_BASE_URL_INVALID) return first;
  return attempt();
}

/** A key that is already gone is a success: the answer of IAM is then `deleted: false`. */
export async function deleteKey(deps: { readonly models: Pick<Models, 'deleteModelCredential'> }, input: DeleteKeyInput): Promise<Exclude<KeyChangeState, null>> {
  const deleted = await callIam(() => deps.models.deleteModelCredential({ scopePrn: input.scopePrn, name: input.name }));
  return deleted.ok ? { ok: true } : writeFailed(deleted.error);
}
