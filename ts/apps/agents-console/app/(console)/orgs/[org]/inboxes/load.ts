// SPDX-License-Identifier: Apache-2.0
//
// The loader of /agents/orgs/[org]/inboxes: the capabilities, then ListOperatedInboxes. It reads no
// agent. A host that cannot serve the page gets no call.
import 'server-only';
import { agentsCapabilities } from '../../../../../lib/capabilities';
import { loadAttention, type AttentionList, type InboxFilter } from '../load';

export type InboxList = Exclude<AttentionList, { kind: 'absent' }> | { readonly kind: 'unavailable' } | { readonly kind: 'no-operations' };

export async function loadInboxList(input: { orgId: string; filter: InboxFilter; pageToken: string }): Promise<InboxList> {
  const caps = await agentsCapabilities();
  if (!caps.reachable) return { kind: 'unavailable' };
  if (!caps.operations) return { kind: 'no-operations' };
  const list = await loadAttention(input, caps);
  // loadAttention gives `absent` only for the two cases above.
  return list.kind === 'absent' ? { kind: 'no-operations' } : list;
}
