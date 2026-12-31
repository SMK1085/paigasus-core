// SPDX-License-Identifier: Apache-2.0
//
// The view model of the Models tab (SMA-1019 spec § 5.2). PLAIN DATA ONLY: the server loader builds
// it, and a later client component receives it, so it never holds a proto message. A 64-bit
// generation is a decimal string. No value here holds a clear key: IAM sends none. No `server-only`
// import and no runtime import: the type imports are erased.
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import type { NodeRef } from '../../../lib/node-tabs';

export type ModelScope = {
  readonly kind: NodeRef['kind'];
  readonly prn: string;
  /** False on a node that is not active, or below one: IAM refuses each change there. */
  readonly writable: boolean;
  /** True only for an archived effective status: the node, or a level above it, is archived. */
  readonly archived: boolean;
};

/** 'unknown' is a provider that this build does not know. */
export type ProviderName = 'anthropic' | 'openai' | 'openai-compatible' | 'unknown';

export const PROVIDER_LABEL: Readonly<Record<ProviderName, string>> = {
  anthropic: 'Anthropic',
  openai: 'OpenAI',
  'openai-compatible': 'OpenAI-compatible',
  unknown: 'Unknown provider',
};

/** The OpenAI API that a model supports. An Anthropic model has none. */
export type ApiSupportName = 'chat_completions' | 'responses' | 'both';

export const API_SUPPORT_LABEL: Readonly<Record<ApiSupportName, string>> = {
  chat_completions: 'Chat Completions',
  responses: 'Responses',
  both: 'Chat Completions and Responses',
};

export type Section<T> = { readonly kind: 'ok'; readonly rows: readonly T[] } | { readonly kind: 'denied' } | { readonly kind: 'error'; readonly error: PaigasusError };

/** USD for 1M tokens, as IAM's decimal text. null is "no price". */
export type PricesView = { readonly input: string | null; readonly output: string | null; readonly cacheRead: string | null; readonly cacheWrite: string | null };

export type KeyRow = {
  readonly id: string;
  readonly name: string;
  readonly provider: ProviderName;
  readonly baseUrl: string | null;
  readonly hint: string;
  readonly active: boolean;
  readonly generation: string;
  /** The names of the models of this scope that use the key. Empty also when the models did not load. */
  readonly usedBy: readonly string[];
};

export type ModelRowView = {
  readonly id: string;
  readonly name: string;
  readonly provider: ProviderName | null;
  readonly vendorModel: string;
  readonly keyId: string;
  readonly keyName: string | null;
  readonly active: boolean;
  /** Why the model is not usable, or null when no cause is known. */
  readonly notUsable: string | null;
  readonly maxOutputTokens: number;
  readonly contextWindowTokens: number;
  readonly prices: PricesView;
  /** null for a project, and when the grants of the scope did not load. */
  readonly grantCount: number | null;
  /** null for an Anthropic model, and when IAM gives no value. */
  readonly apiSupport: ApiSupportName | null;
  /** IAM holds a value that this build does not know. An edit must then send no value. */
  readonly apiSupportUnknown?: true;
  /** "Ask for usage in chat streams": the value that applies. An older IAM sends false. */
  readonly askStreamUsage: boolean;
};

export type GrantedRow = {
  readonly modelId: string;
  /** The model id when IAM sent no entry for the model. */
  readonly name: string;
  readonly provider: ProviderName | null;
  /** '' when the owner is not known. */
  readonly ownerLabel: string;
  readonly notUsable: string | null;
  /** False when the page cannot say if the model is usable: the row then shows no status. */
  readonly statusKnown: boolean;
};

export type AvailableRow = {
  readonly name: string;
  readonly provider: ProviderName;
  readonly ownerLabel: string;
  readonly maxOutputTokens: number;
  readonly contextWindowTokens: number;
};

/** A key that IAM stored. `keyId` and `active` come from the answer of IAM. */
export type KeySaved = { readonly ok: true; readonly keyId: string; readonly active: boolean };

/**
 * A write of the tab that failed. `unknownResult` is true when the write went to IAM and no readable
 * answer came back: the change can be saved or not. `error` holds no message of IAM and no clear key.
 */
export type WriteFailure = {
  readonly ok: false;
  readonly error: PaigasusError;
  readonly unknownResult?: boolean;
};

export type KeyFailure = WriteFailure & {
  /** True when IAM refused a state change two times: another person changed the key at that time. */
  readonly changedElsewhere?: boolean;
};

export type KeySaveState = null | KeySaved | KeyFailure;

/** The result of "disable", "enable" and "delete". It is an ActionState with `unknownResult`. */
export type KeyChangeState = null | { readonly ok: true } | KeyFailure;

/** The result of "add a model" and "edit". `replacedExisting`: "add" replaced a model with the name. */
export type ModelSaveState = null | { readonly ok: true; readonly replacedExisting: boolean } | WriteFailure;

/** The result of "disable", "enable" and "delete" of a model. It is an ActionState with `unknownResult`. */
export type ModelChangeState = null | { readonly ok: true } | WriteFailure;

/** The result of "Grant" and "Revoke". It is an ActionState with `unknownResult`. */
export type GrantChangeState = null | { readonly ok: true } | WriteFailure;

/** A team or project of the "Grants" panel. `label` is its PRN when no name is known. */
export type GranteeChoice = { readonly prn: string; readonly kind: 'team' | 'project'; readonly label: string };

/**
 * What the "Grants" panel of a model shows. `granted` holds the grantees of the model. `choices` holds
 * each team and project that the loader found, also a granted one. `complete` is false when a bound
 * or a failed call left nodes out of `choices`.
 */
export type GrantPanelData =
  { readonly ok: true; readonly granted: readonly GranteeChoice[]; readonly choices: readonly GranteeChoice[]; readonly complete: boolean } | { readonly ok: false; readonly error: PaigasusError };

export type ModelsView =
  | { readonly kind: 'off' }
  | { readonly kind: 'degraded' }
  | { readonly kind: 'denied' }
  | {
      readonly kind: 'ok';
      readonly canManage: boolean;
      readonly canGrant: boolean;
      readonly testable: boolean;
      /** null when the person cannot manage models. On an archived node: cannot restore it. */
      readonly keys: Section<KeyRow> | null;
      readonly models: Section<ModelRowView>;
      /** null for an organization. */
      readonly granted: Section<GrantedRow> | null;
      readonly available: Section<AvailableRow>;
    };

export function priceText(price: string | null | undefined): string {
  return price === null || price === undefined ? 'no price' : `$${price}`;
}

/** What the page knows of one entry of the available models. */
export type AvailableName = { readonly name: string; readonly ownerScopePrn: string };

const NOT_USABLE = {
  modelDisabled: 'The model is disabled.',
  keyDisabled: 'The key of this model is disabled.',
  replaced: 'Another model with this name takes its place here.',
  unknown: 'Not usable now.',
} as const;

const isAvailable = (model: AvailableName, available: readonly AvailableName[]): boolean => available.some((entry) => entry.name === model.name && entry.ownerScopePrn === model.ownerScopePrn);

/** The cause that the list of available models shows. null for a usable model, and when the list did not load. */
function causeFromAvailable(model: AvailableName, available: readonly AvailableName[] | null): string | null {
  return available === null || isAvailable(model, available) ? null : NOT_USABLE.unknown;
}

/**
 * The one reason of a granted model (spec § 5.2), the first match. `available` is null when that list
 * did not load. `ownNames` holds the names of the models of the scope itself. It is null when they
 * did not load, and on an archived scope, whose models take no name. A model of the scope takes its
 * name also when it is disabled (IAM's model_registry/resolve.rs).
 */
export function notUsableReason(
  granted: AvailableName & { readonly disabled: boolean; readonly keyDisabled: boolean },
  available: readonly AvailableName[] | null,
  ownNames: ReadonlySet<string> | null = null,
): string | null {
  if (granted.disabled) return NOT_USABLE.modelDisabled;
  if (granted.keyDisabled) return NOT_USABLE.keyDisabled;
  if (available !== null && isAvailable(granted, available)) return null;
  if (ownNames?.has(granted.name) === true || available?.some((entry) => entry.name === granted.name) === true) return NOT_USABLE.replaced;
  return causeFromAvailable(granted, available);
}

/**
 * The same for a model of the scope itself. `key` is null when the page did not load the keys. No
 * other model takes its name: in IAM the model of the scope itself always wins.
 */
export function ownNotUsableReason(
  model: AvailableName & { readonly disabled: boolean },
  key: { readonly name: string; readonly disabled: boolean } | null,
  available: readonly AvailableName[] | null,
): string | null {
  if (model.disabled) return NOT_USABLE.modelDisabled;
  if (key?.disabled === true) return `The key "${key.name}" is disabled.`;
  return causeFromAvailable(model, available);
}
