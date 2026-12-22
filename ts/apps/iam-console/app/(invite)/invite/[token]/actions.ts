// SPDX-License-Identifier: Apache-2.0
'use server';

// The accept action of the invite page (SMA-974 spec § 9.3, plan D7). It gets its client through
// iamClientsForAction(), which answers `relogin` and never redirects: the form then reloads the page, and the page
// sends the person to the login and back to the same link (Review Focus 5). The action reads the token from the
// request header that proxy.ts sets from the URL path, NEVER from the form: so the token is not in a hidden field
// or a bound argument, and does not reach client JavaScript. proxy.ts deletes a header that the browser sent.
// No mayI: IAM decides. No revalidatePath: the navigation to the node page is a full load.
import { headers } from 'next/headers';
import { formFields } from '@paigasus/console-core';
import { iamClientsForAction } from '../../../../lib/console';
import { INVITE_TOKEN_HEADER } from '../../../../lib/invite';
import { acceptInvite, acceptInviteForm, type AcceptResult } from './commands';

export type AcceptState = AcceptResult | null;

export async function acceptInviteAction(_previous: AcceptState, form: FormData): Promise<AcceptState> {
  const clients = await iamClientsForAction();
  if (!clients.ok) return { ok: false, reason: clients.error.presentation === 'relogin' ? 'relogin' : 'generic' };
  const parsed = acceptInviteForm.safeParse(formFields(form, []));
  if (!parsed.success) return { ok: false, reason: 'generic' };
  const token = (await headers()).get(INVITE_TOKEN_HEADER);
  return acceptInvite({ invitations: clients.value.invitations, tenancy: clients.value.tenancy }, token);
}
