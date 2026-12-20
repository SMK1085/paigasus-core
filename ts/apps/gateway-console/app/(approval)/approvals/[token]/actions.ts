// SPDX-License-Identifier: Apache-2.0
'use server';

// The Server Action of the approval page (SMA-795). approvalClientForAction() runs first and never
// redirects: a redirect from an action carries no base path and leaves the zone (plan D1). A
// missing session is a `relogin` result, and the form shows a link back to the approval path.
// There is no revalidatePath and no navigation. The token never goes into a log line.
import { formFields } from '@paigasus/console-core';
import { approvalClientForAction, isApprovalTokenShape } from '../../../../lib/agents';
import { decideApproval, decideForm } from './commands';
import type { DecideState } from '@paigasus/ui';

export async function decideApprovalAction(_previous: DecideState, form: FormData): Promise<DecideState> {
  const access = await approvalClientForAction();
  if (access.kind === 'not-configured') return { kind: 'failure', failure: 'not-configured', correlationId: null };
  if (access.kind === 'relogin') return { kind: 'failure', failure: 'relogin', correlationId: null };
  const fields = formFields(form, ['token', 'decision']);
  const parsed = decideForm.safeParse(fields);
  if (!parsed.success) {
    // A bad token is an invalid link. Any other bad field is a bad choice.
    return { kind: 'failure', failure: isApprovalTokenShape(fields.token) ? 'invalid-input' : 'invalid-link', correlationId: null };
  }
  return decideApproval({ client: access.client }, parsed.data);
}
