// SPDX-License-Identifier: Apache-2.0
//
// Fixtures and helpers for the operator page tests: the inbox page, the event page, the approval page and
// the organization page. The fixtures use the init shape of the proto messages, with plain objects.
import { isValidElement, type ReactElement, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { ZoneProvider } from '@paigasus/app-shell';
import { EventDeadReason, InboxAccess, InboxEventStatus, PendingApprovalHidden, ApprovalState } from '@paigasus/sdk/agents';
import { agentPrn } from '../../lib/agent-prn';
import type { IntegrationEnv } from './support';

export const ORG = '0190a100-0000-7000-8000-00000000000a';
export const OTHER_ORG = '0190a100-0000-7000-8000-00000000000b';
export const AGENT = '0190a100-0000-7000-8000-0000000000a1';
export const INBOX = '0190a1e0-0000-7000-8000-0000000000b1';
export const OTHER_INBOX = '0190a1e0-0000-7000-8000-0000000000b2';
export const EVENT = '0190a1e1-0000-7000-8000-0000000000c1';
export const PRINCIPAL = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e1';
export const SERVICE_ACCOUNT = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e2';
export const REPLAYER = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e3';

/** 2023-11-14T22:13:20Z */
export const T = { seconds: 1_700_000_000n, nanos: 0 };
/** 2100-01-01T00:00:00Z */
export const FAR = { seconds: 4_102_444_800n, nanos: 0 };

export const inboxPrnOf = (inbox: string = INBOX, org: string = ORG): string => `prn:pgs:agents::${org}:inbox/${inbox}`;

export const ALL_CAPABILITIES = ['agents.registry', 'agents.operations', 'agents.approvals'];

/** The text that the admin must never see. Each fixture of a private field holds one of these. */
export const SECRET = {
  subject: 'SECRET-SUBJECT-4711',
  body: 'SECRET-BODY-4711',
  lastError: 'SECRET-LAST-ERROR-4711',
  output: 'SECRET-OUTPUT-4711',
  runError: 'SECRET-RUN-ERROR-4711',
  tool: 'SECRET-TOOL-4711',
  prompt: 'SECRET-PROMPT-4711',
  args: 'SECRET-ARGS-4711',
} as const;

export const SECRETS: readonly string[] = Object.values(SECRET);

export function operatedInbox(over: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    inboxPrn: inboxPrnOf(),
    agentPrn: agentPrn(ORG, AGENT),
    agentName: 'support',
    principalPrn: PRINCIPAL,
    access: InboxAccess.OWNER,
    deadEvents: 2n,
    openApprovals: 1n,
    agentArchived: false,
    ...over,
  };
}

export function eventSummary(over: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    eventId: EVENT,
    type: 'ticket.created',
    source: 'helpdesk',
    receivedAt: T,
    status: InboxEventStatus.DEAD,
    attempts: 5,
    deadReason: EventDeadReason.MAX_ATTEMPTS,
    waitingOnApproval: false,
    replayCount: 0,
    ...over,
  };
}

export function content(over: Record<string, unknown> = {}): Record<string, unknown> {
  return { subject: SECRET.subject, dataJson: `{"note":"${SECRET.body}"}`, dataTruncated: false, lastError: SECRET.lastError, ...over };
}

export function run(over: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    runId: '0190a1e2-0000-7000-8000-0000000000d1',
    inboxPrn: inboxPrnOf(),
    status: 'failed',
    report: '',
    errorClass: 'tool_error',
    startedAt: T,
    finishedAt: { seconds: 1_700_000_060n, nanos: 0 },
    inputTokens: 120n,
    outputTokens: 30n,
    access: InboxAccess.OWNER,
    finalOutput: SECRET.output,
    error: SECRET.runError,
    ...over,
  };
}

export function pending(over: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    approvalId: '0190a1e3-0000-7000-8000-0000000000f1',
    inboxPrn: inboxPrnOf(),
    agentName: 'support',
    createdAt: T,
    expiresAt: FAR,
    access: InboxAccess.OWNER,
    approval: {
      deferralId: '0190a1e3-0000-7000-8000-0000000000f2',
      tool: SECRET.tool,
      prompt: SECRET.prompt,
      displayArgs: SECRET.args,
      argsHash: 'sha256:abc',
      expiresAt: FAR,
      state: ApprovalState.OPEN,
      agentName: 'support',
      inboxPrn: inboxPrnOf(),
    },
    ...over,
  };
}

/** The row an admin gets: no approval, and the reason. */
export function hiddenPending(access: InboxAccess, hidden: PendingApprovalHidden): Record<string, unknown> {
  const row = pending({ access, hidden });
  delete row['approval'];
  return row;
}

export function resetHost(env: IntegrationEnv, capabilities: string[] = ALL_CAPABILITIES): void {
  env.agentsHttp.setReachable(true);
  env.agentsHttp.setServiceInfo({ service: 'agents', version: '1.2.3', capabilities });
  env.agents.setHandlers({});
  env.agents.registryCalls.length = 0;
  env.agents.operatorCalls.length = 0;
  env.iam.setHandlers({
    'users.batchGetUsers': (req) => ({
      users: req.principalPrns.includes(PRINCIPAL) ? [{ prn: PRINCIPAL, email: 'owner@example.test', displayName: 'Owner', status: 'active' }] : [],
    }),
  });
}

export const operatorMethods = (env: IntegrationEnv): string[] => env.agents.operatorCalls.map((call) => call.method);

export function inZone(element: ReactNode): string {
  return renderToStaticMarkup(
    <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
      {element}
    </ZoneProvider>,
  );
}

// ---- the flight walk -----------------------------------------------------------------------------

export type Flight = { readonly text: string; readonly protoMessages: number };

const REACT_FRAGMENT = Symbol.for('react.fragment');

/**
 * What a server render hands to the RSC payload, approximated. It walks the element tree that a page
 * returns and calls each function component, as a server render does. It records every prop of every
 * element, also of a component that it cannot call (a client component that needs a hook), so a prop
 * that holds a secret is seen even when the component is opaque. `protoMessages` counts the objects with
 * a `$typeName`: a whole proto message that was passed as a prop.
 */
export async function flightOf(root: ReactNode): Promise<Flight> {
  const parts: string[] = [];
  let protoMessages = 0;
  const record = (value: unknown): void => {
    parts.push(JSON.stringify(value, (_key, v: unknown) => (typeof v === 'bigint' ? v.toString() : typeof v === 'function' || typeof v === 'symbol' || isValidElement(v) ? undefined : v)) ?? '');
  };
  const countProto = (value: unknown, seen: Set<unknown>): void => {
    if (typeof value !== 'object' || value === null || seen.has(value)) return;
    seen.add(value);
    if ('$typeName' in value) protoMessages += 1;
    if (isValidElement(value)) return;
    for (const child of Object.values(value)) countProto(child, seen);
  };
  async function walk(node: ReactNode): Promise<void> {
    if (node === null || node === undefined || typeof node === 'boolean') return;
    if (typeof node === 'string' || typeof node === 'number' || typeof node === 'bigint') {
      parts.push(String(node));
      return;
    }
    if (Array.isArray(node)) {
      for (const child of node) await walk(child as ReactNode);
      return;
    }
    if (!isValidElement(node)) return;
    const element = node as ReactElement<Record<string, unknown>>;
    const { children, ...rest } = element.props;
    record(rest);
    countProto(rest, new Set());
    const type = element.type as unknown;
    if (typeof type === 'string' || type === REACT_FRAGMENT) return await walk(children as ReactNode);
    if (typeof type === 'function') {
      try {
        const out = await (type as (props: unknown) => unknown)(element.props);
        return await walk(out as ReactNode);
      } catch {
        return await walk(children as ReactNode);
      }
    }
    return await walk(children as ReactNode);
  }
  await walk(root);
  return { text: parts.join('\n'), protoMessages };
}
