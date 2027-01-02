// SPDX-License-Identifier: Apache-2.0
//
// The inputs and the results of the actions of an external agent (SMA-1041). This file holds types only,
// and no 'use client' or 'server-only' marker, so a server module and a client component can both import
// it. A result is fixed data. It never holds a message of the agent host, or a text that the user typed.
// An input can hold a credential. A result never holds it.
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

/** What an edit does with the credential. */
export type CredentialChangeInput = { readonly kind: 'set'; readonly value: string } | { readonly kind: 'remove' };

/** An empty `credential` means "no credential". */
export type RegisterExternalInput = ExternalAgentFields & { readonly orgId: string; readonly label: string; readonly credential?: string };

/**
 * `changes` holds only the fields that the user changed. The host keeps the value of an absent field.
 * `credential` is permitted only together with `url`.
 */
export type UpdateExternalInput = {
  readonly agentPrn: string;
  readonly version: string;
  readonly changes: Partial<ExternalAgentFields> & { readonly credential?: CredentialChangeInput };
};

/** `version` is absent for a disable, so a disable works at once, also after a change of another admin. */
export type SetExternalEnabledInput = { readonly agentPrn: string; readonly enabled: boolean; readonly version?: string };

export type SetExternalCredentialInput = { readonly agentPrn: string; readonly version: string; readonly credential: string };
export type ClearExternalCredentialInput = { readonly agentPrn: string; readonly version: string };

/** The declared framework (SMA-1054). A clear is its own kind, so an empty name never clears. */
export type SetExternalFrameworkInput = {
  readonly agentPrn: string;
  readonly version: string;
  readonly change: { readonly kind: 'set'; readonly name: string } | { readonly kind: 'clear' };
};

/** `credentialChoice` is the field of the form that says what happens to a stored credential. */
export type ExternalField = 'label' | 'description' | 'url' | 'entryPaths' | 'healthPath' | 'credential' | 'credentialChoice' | 'framework';

/** `unknown`: the answer was lost, so the write may have happened. */
export type ExternalFailure = {
  readonly kind: 'failure';
  readonly failure:
    | 'name-taken'
    | 'limit-reached'
    | 'version-mismatch'
    | 'archived'
    | 'forbidden'
    | 'credential-decision-required'
    | 'credential-not-configured'
    | 'credential-sealing-failed'
    | 'credential-changed'
    /** The host has no SetDeclaredFramework. */
    | 'framework-not-supported'
    | 'unknown'
    | 'other';
  readonly presentation: Presentation;
  readonly correlationId: string | null;
};

/** `empty`: the value is refused because the field was empty. Only the browser sets it. */
export type ExternalInvalid = { readonly kind: 'invalid'; readonly field: ExternalField | null; readonly empty?: true };
export type ExternalRefusal = ExternalInvalid | { readonly kind: 'relogin' } | ExternalFailure;
/** `credentialMissing`: the write is done, but the host did not store the credential that it got. */
export type RegisterExternalResult = { readonly kind: 'registered'; readonly agentId: string; readonly credentialMissing?: true } | ExternalRefusal;
export type ChangeExternalResult = { readonly kind: 'done'; readonly credentialMissing?: true } | ExternalRefusal;
