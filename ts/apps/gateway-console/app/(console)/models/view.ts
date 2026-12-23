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
  readonly orgId: string;
  /** False on a node that is not active, or below one: IAM refuses each change there. */
  readonly writable: boolean;
};

/** 'unknown' is a provider that this build does not know. */
export type ProviderName = 'anthropic' | 'openai' | 'openai-compatible' | 'unknown';

export const PROVIDER_LABEL: Readonly<Record<ProviderName, string>> = {
  anthropic: 'Anthropic',
  openai: 'OpenAI',
  'openai-compatible': 'OpenAI-compatible',
  unknown: 'Unknown provider',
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

export type ModelsView =
  | { readonly kind: 'off' }
  | { readonly kind: 'degraded' }
  | { readonly kind: 'denied' }
  | {
      readonly kind: 'ok';
      readonly canManage: boolean;
      readonly canGrant: boolean;
      readonly testable: boolean;
      /** null when the person cannot manage models. */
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
  if (available === null || isAvailable(model, available)) return null;
  return available.some((entry) => entry.name === model.name) ? NOT_USABLE.replaced : NOT_USABLE.unknown;
}

/** The one reason of a granted model (spec § 5.2), the first match. `available` is null when that list did not load. */
export function notUsableReason(granted: AvailableName & { readonly disabled: boolean; readonly keyDisabled: boolean }, available: readonly AvailableName[] | null): string | null {
  if (granted.disabled) return NOT_USABLE.modelDisabled;
  if (granted.keyDisabled) return NOT_USABLE.keyDisabled;
  return causeFromAvailable(granted, available);
}

/** The same for a model of the scope itself. `key` is null when the page did not load the keys. */
export function ownNotUsableReason(
  model: AvailableName & { readonly disabled: boolean },
  key: { readonly name: string; readonly disabled: boolean } | null,
  available: readonly AvailableName[] | null,
): string | null {
  if (model.disabled) return NOT_USABLE.modelDisabled;
  if (key?.disabled === true) return `The key "${key.name}" is disabled.`;
  return causeFromAvailable(model, available);
}
