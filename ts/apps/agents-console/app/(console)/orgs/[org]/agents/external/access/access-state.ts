// SPDX-License-Identifier: Apache-2.0
//
// The view, the inputs and the results of the access card of an external agent (SMA-1073). This file holds
// types only, and no 'use client' or 'server-only' marker, so a server module and a client component can
// both import it. A result is fixed data. It never holds a message of IAM or of the agent host.
import type { PaigasusError, Presentation } from '@paigasus/sdk/errors/types';

/** One principal with the role `agent_user` at this agent, at the organization, or at both. */
export type AccessRow = {
  readonly principalPrn: string;
  /** The email of a person, the name of a service account, or the PRN. */
  readonly name: string;
  readonly principal: 'person' | 'service-account';
  /** `null`: the list of this agent is cut, and it does not show if the principal has a grant there. */
  readonly atAgent: boolean | null;
  /** The grant at this agent. It is `null` unless `atAgent` is true. */
  readonly grantId: string | null;
  /** `null`: the console could not read the complete list of the organization. */
  readonly atOrganization: boolean | null;
};

export type AccessOk = {
  readonly kind: 'ok';
  readonly rows: readonly AccessRow[];
  readonly canGrant: boolean;
  readonly canRevoke: boolean;
  /** The organization is archived, so IAM refuses each change. */
  readonly readOnly: boolean;
  /** The list of this agent has more grants than the card shows. */
  readonly truncated: boolean;
  /** The console read all grants at the organization. */
  readonly organizationKnown: boolean;
};

export type AccessView =
  | AccessOk
  /** IAM has no role administration. */
  | { readonly kind: 'disabled' }
  /** IAM gave no service information, so the console does not know what it can do. */
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'denied' }
  | { readonly kind: 'error'; readonly error: PaigasusError };

export type GrantAccessInput = { readonly agentPrn: string; readonly principalPrn: string };
export type RevokeAccessInput = { readonly agentPrn: string; readonly principalPrn: string; readonly grantId: string };

/**
 * `not-checked`: a read before the write failed, so nothing is written.
 * `changed`: the grant of the page is gone, and the principal has a new one.
 * `unknown`: the answer to the write was lost, so the write may have happened.
 */
export type AccessFailure = {
  readonly kind: 'failure';
  readonly failure: 'grants-disabled' | 'archived' | 'forbidden' | 'principal-not-found' | 'not-checked' | 'changed' | 'unknown' | 'other';
  readonly presentation: Presentation;
  readonly correlationId: string | null;
};
export type AccessRefusal = { readonly kind: 'invalid' } | { readonly kind: 'relogin' } | AccessFailure;

/** `atOrganization` after a removal: `null` when the console could not read it. */
export type AccessDone = { readonly kind: 'done'; readonly effect: 'granted' | 'already' } | { readonly kind: 'done'; readonly effect: 'removed'; readonly atOrganization: boolean | null };
export type AccessResult = AccessDone | AccessRefusal;

export type Person = { readonly prn: string; readonly name: string; readonly email: string };
export type PeopleAnswer = { readonly kind: 'ok'; readonly people: readonly Person[] } | { readonly kind: 'relogin' } | { readonly kind: 'forbidden' } | { readonly kind: 'unavailable' };
