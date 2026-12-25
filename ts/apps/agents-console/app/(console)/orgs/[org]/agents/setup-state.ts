// SPDX-License-Identifier: Apache-2.0
//
// The inputs and the results of the agent setup actions (SMA-1001). This file holds types only, and no
// 'use client' or 'server-only' marker, so a server module and a client component can both import it.
// A result is fixed data. It never holds a message of the agent host, or a text that the user typed.
import type { Presentation } from '@paigasus/sdk/errors/types';

/** What the create form sends. A plain argument, not a form field: a form field changes LF to CRLF. */
export type CreateAgentInput = {
  readonly orgId: string;
  readonly name: string;
  readonly model: string;
  readonly instructions: string;
  readonly tools: string[];
  /** The egress domains as the user typed them, one on each line. */
  readonly egressText: string;
};

export type AgentField = 'name' | 'model' | 'instructions' | 'tools' | 'egressDomains';

/** A refusal or a failure of a setup write. `unknown`: the answer was lost, so the write may have happened. */
export type SetupFailure = {
  readonly kind: 'failure';
  readonly failure: 'name-taken' | 'options-changed' | 'model-api-unsupported' | 'gateway-org-taken' | 'inbox-exists' | 'agent-archived' | 'forbidden' | 'unknown' | 'other';
  readonly presentation: Presentation;
  readonly correlationId: string | null;
};

export type CreateAgentResult = { readonly kind: 'created'; readonly agentId: string } | { readonly kind: 'invalid'; readonly field: AgentField | null } | { readonly kind: 'relogin' } | SetupFailure;

/** The principal of a new inbox. `me` has no PRN: the server reads it, and the browser never sends it. */
export type BindTarget = { readonly kind: 'me' } | { readonly kind: 'service-account'; readonly prn: string };

export type BindInboxInput = { readonly agentPrn: string; readonly target: BindTarget };

export type BindInboxResult = { readonly kind: 'bound'; readonly inboxId: string } | { readonly kind: 'invalid' } | { readonly kind: 'relogin' } | SetupFailure;

/** The active service accounts that the organization node owns. `truncated`: the list does not show all of them. */
export type ServiceAccountChoices =
  | { readonly kind: 'ok'; readonly accounts: { readonly prn: string; readonly name: string }[]; readonly truncated: boolean }
  | { readonly kind: 'forbidden' }
  | { readonly kind: 'relogin' }
  | { readonly kind: 'unavailable' };
