// SPDX-License-Identifier: Apache-2.0
//
// The inputs and the results of the actions of an external agent (SMA-1041). This file holds types only,
// and no 'use client' or 'server-only' marker, so a server module and a client component can both import
// it. A result is fixed data. It never holds a message of the agent host, or a text that the user typed.
import type { Presentation } from '@paigasus/sdk/errors/types';

/** How a run starts. The registry accepts only `interactive` in its first version. */
export type EntryPathName = 'interactive' | 'agent-call' | 'inbox';

/** The values that an admin can change after the registration. */
export type ExternalAgentFields = {
  readonly description: string;
  readonly url: string;
  readonly entryPaths: EntryPathName[];
  readonly allowSystemMessages: boolean;
  /** An empty text means "no health path". */
  readonly healthPath: string;
};

export type RegisterExternalInput = ExternalAgentFields & { readonly orgId: string; readonly label: string };

/** `changes` holds only the fields that the user changed. The host keeps the value of an absent field. */
export type UpdateExternalInput = { readonly agentPrn: string; readonly version: string; readonly changes: Partial<ExternalAgentFields> };

/** `version` is absent for a disable, so a disable works at once, also after a change of another admin. */
export type SetExternalEnabledInput = { readonly agentPrn: string; readonly enabled: boolean; readonly version?: string };

export type ExternalField = 'label' | 'description' | 'url' | 'entryPaths' | 'healthPath';

/** `unknown`: the answer was lost, so the write may have happened. */
export type ExternalFailure = {
  readonly kind: 'failure';
  readonly failure: 'name-taken' | 'limit-reached' | 'version-mismatch' | 'archived' | 'forbidden' | 'unknown' | 'other';
  readonly presentation: Presentation;
  readonly correlationId: string | null;
};

export type ExternalRefusal = { readonly kind: 'invalid'; readonly field: ExternalField | null } | { readonly kind: 'relogin' } | ExternalFailure;
export type RegisterExternalResult = { readonly kind: 'registered'; readonly agentId: string } | ExternalRefusal;
export type ChangeExternalResult = { readonly kind: 'done' } | ExternalRefusal;
