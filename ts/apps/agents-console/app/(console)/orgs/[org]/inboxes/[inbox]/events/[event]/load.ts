// SPDX-License-Identifier: Apache-2.0
//
// The loader of /agents/orgs/[org]/inboxes/[inbox]/events/[event]. The checks come in this order:
// the capabilities, the inbox (its org and id must be the ones of the URL), then the event. The event
// must be the event of the URL, and its runs must be runs of this inbox.
//
// The private fields are read through lib/operator-view.ts, which reads them only for an access level
// that may see them. The page never gets the content of an event for an admin.
import 'server-only';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { callAgents, operatorClient } from '../../../../../../../../lib/agents';
import { agentsCapabilities } from '../../../../../../../../lib/capabilities';
import { loadOperatedInbox } from '../../../../../../../../lib/operated-inbox';
import { principalLabels } from '../../../../../../../../lib/principals';
import { accessOf, toContentView, toEventSummary, toRunView, type AccessView, type EventContentView, type EventSummaryView, type RunView } from '../../../../../../../../lib/operator-view';

export type EventPage =
  | {
      readonly kind: 'ok';
      readonly agentName: string;
      readonly principalPrn: string;
      readonly labels: ReadonlyMap<string, string>;
      readonly event: EventSummaryView;
      readonly access: AccessView;
      readonly content: EventContentView | null;
      readonly runs: RunView[];
    }
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'no-operations' }
  | { readonly kind: 'not-found' }
  | { readonly kind: 'error'; readonly error: PaigasusError };

export async function loadEvent(input: { orgId: string; inboxId: string; eventId: string }): Promise<EventPage> {
  const caps = await agentsCapabilities();
  if (!caps.reachable) return { kind: 'unavailable' };
  if (!caps.operations) return { kind: 'no-operations' };
  const found = await loadOperatedInbox(input.orgId, input.inboxId);
  if (found.kind !== 'ok') return found;
  const client = await operatorClient();
  const result = await callAgents('GetInboxEvent', () => client.getInboxEvent({ inboxPrn: found.prn, eventId: input.eventId }));
  if (!result.ok) return { kind: 'error', error: result.error };
  const raw = result.value.event;
  if (raw === undefined || raw.eventId.toLowerCase() !== input.eventId) return { kind: 'not-found' };
  const event = toEventSummary(raw);
  const access = accessOf(result.value.access);
  const runs = result.value.runs.filter((run) => run.inboxPrn === found.prn).map(toRunView);
  const labels = await principalLabels([found.inbox.principalPrn, ...(event.replayedBy === '' ? [] : [event.replayedBy])], input.orgId);
  return { kind: 'ok', agentName: found.inbox.agentName, principalPrn: found.inbox.principalPrn, labels, event, access, content: toContentView(access, result.value.content), runs };
}
