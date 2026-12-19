// SPDX-License-Identifier: Apache-2.0
//
// The names of principals for a page: the email of a user, and the PRN for anyone else.
//
// It calls BatchGetUsers, with a short timeout, through the IAM clients of the console (callIam). A failure gives the PRN for
// every principal of the failed chunk, and the page still shows. No agent text and no agent content
// goes into this call: it holds principal PRNs and the PRN of the organization only.
import 'server-only';
import { callIam, organizationPrn, requestCorrelationId } from '@paigasus/console-core';
import { currentSession, iamClientsForToken } from './console';

/** BatchGetUsers takes at most 200 PRNs a call. */
const BATCH_GET_MAX = 200;

/**
 * The time that a page waits for the labels. A label is a nicety: the PRN is a complete answer. A slow
 * IAM must not hold the page, so the call has a short deadline, and a timeout gives the PRN.
 */
export const LABEL_TIMEOUT_MS = 2000;

/**
 * The label of each PRN in `prns`: the email when IAM knows the user in the scope of the organization,
 * else the PRN. Every PRN has an entry. IAM leaves out a PRN that is not a user in scope, with no error.
 */
export async function principalLabels(prns: readonly string[], orgId: string, timeoutMs: number = LABEL_TIMEOUT_MS): Promise<ReadonlyMap<string, string>> {
  const unique = [...new Set(prns)];
  const labels = new Map<string, string>(unique.map((prn) => [prn, prn]));
  if (unique.length === 0) return labels;
  const session = await currentSession();
  const clients = iamClientsForToken(session.accessToken, await requestCorrelationId());
  const scopePrn = organizationPrn(orgId);
  const chunks: string[][] = [];
  for (let i = 0; i < unique.length; i += BATCH_GET_MAX) chunks.push(unique.slice(i, i + BATCH_GET_MAX));
  const answers = await Promise.all(chunks.map((principalPrns) => callIam(() => clients.users.batchGetUsers({ scopePrn, principalPrns }, { timeoutMs }))));
  for (const answer of answers) {
    if (!answer.ok) continue;
    for (const user of answer.value.users) {
      if (labels.has(user.prn) && user.email !== '') labels.set(user.prn, user.email);
    }
  }
  return labels;
}
