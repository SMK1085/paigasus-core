// SPDX-License-Identifier: Apache-2.0
//
// The loader of the record page (SMA-1163). One GetUsageRecord call, and at most one BatchGetUsers call
// for a person. The gateway authorizes the scope before it reads the id, and it gives one not-found
// answer for an unknown, a foreign and a removed record. So this loader does the same work for each.
import 'server-only';
import { organizationPrn } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { callUsage } from '../../../lib/usage';
import { pageRefusal, scopePrnOf, type UsageScope } from '../usage/lists';
import { emailsOf } from '../usage/principals';
import { visibilityOf } from '../usage/view';
import type { LogsLoadDeps } from './load';
import { recordView, type RecordView } from './record-view';
import { isPerson } from './view';

export type RecordLoad =
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'not-found' }
  | { readonly kind: 'page-error'; readonly error: PaigasusError }
  | { readonly kind: 'section-error'; readonly error: PaigasusError }
  | { readonly kind: 'ok'; readonly record: RecordView };

/** `id` is a UUID: the page checks it before this call. */
export async function loadRecord(deps: LogsLoadDeps, scope: UsageScope, id: string): Promise<RecordLoad> {
  const { client } = deps;
  if (deps.state === 'absent' || client === null) return { kind: 'unavailable' };
  const got = await callUsage('GetUsageRecord', () => client.getUsageRecord({ scopePrn: scopePrnOf(scope), id: id.toLowerCase() }, deps.options));
  if (!got.ok) return pageRefusal(got.error) ?? { kind: 'section-error', error: got.error };
  const answer = got.value;
  // As in the list: only a record of an organization in the view of an administrator can be a person
  // who needs an email address.
  const person = visibilityOf(answer.visibility) === 'scope' && scope.kind === 'organization' && answer.record !== undefined && isPerson(answer.record) ? answer.record.principalPrn : null;
  const emails = person === null ? new Map<string, string>() : await emailsOf(deps.users, organizationPrn(scope.orgId), [person]);
  const record = recordView(answer, scope, emails);
  return record === null ? { kind: 'not-found' } : { kind: 'ok', record };
}
