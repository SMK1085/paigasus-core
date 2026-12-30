// SPDX-License-Identifier: Apache-2.0
//
// Fixtures and helpers for the operator page tests: the inbox page, the event page, the approval page and
// the organization page. The fixtures use the init shape of the proto messages, with plain objects.
import { isValidElement, type ReactElement, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { ZoneProvider } from '@paigasus/app-shell';
import { ToastProvider } from '@paigasus/ui';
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
export const MEMORY_CAPABILITIES = [...ALL_CAPABILITIES, 'agents.memory'];
export const TIMER_CAPABILITIES = [...MEMORY_CAPABILITIES, 'agents.timers'];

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
    errorClass: 'deterministic',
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
      {/* AppShell mounts it in the app. */}
      <ToastProvider>{element}</ToastProvider>
    </ZoneProvider>,
  );
}

// ---- the flight walk -----------------------------------------------------------------------------

export type Flight = { readonly text: string; readonly protoMessages: number };

const REACT_FRAGMENT = Symbol.for('react.fragment');

/**
 * The error of a client component that a plain call cannot run: it calls a hook outside a render, so
 * React has no dispatcher. Any other error from a component is a defect and the walk throws it again.
 */
const HOOK_ERROR = /Invalid hook call|Cannot read properties of null \(reading 'use\w*'\)/;

/** A JSON-able copy of `value`: a Map is its entries, a Set is its items, a bigint is a string. An element is not copied. */
function plain(value: unknown, seen: Set<unknown>): unknown {
  if (typeof value === 'bigint') return value.toString();
  if (typeof value !== 'object' || value === null) return typeof value === 'function' || typeof value === 'symbol' ? undefined : value;
  if (isValidElement(value) || seen.has(value)) return undefined;
  seen.add(value);
  if (value instanceof Map) return { $map: [...value.entries()].map(([k, v]) => [plain(k, seen), plain(v, seen)]) };
  if (value instanceof Set) return { $set: [...value.values()].map((v) => plain(v, seen)) };
  if (Array.isArray(value)) return value.map((v) => plain(v, seen));
  return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, plain(v, seen)]));
}

/** Every element that sits in `value`, at any depth: in an object, an array, a Map or a Set. */
function elementsIn(value: unknown, seen: Set<unknown>, out: ReactElement[]): void {
  if (typeof value !== 'object' || value === null || seen.has(value)) return;
  if (isValidElement(value)) {
    out.push(value);
    return;
  }
  seen.add(value);
  const children = value instanceof Map ? [...value.keys(), ...value.values()] : value instanceof Set ? [...value.values()] : Object.values(value);
  for (const child of children) elementsIn(child, seen, out);
}

/** The number of objects with a `$typeName` in `value`: whole proto messages. Maps and sets are walked. */
function protoCount(value: unknown, seen: Set<unknown>): number {
  if (typeof value !== 'object' || value === null || seen.has(value) || isValidElement(value)) return 0;
  seen.add(value);
  const children = value instanceof Map ? [...value.keys(), ...value.values()] : value instanceof Set ? [...value.values()] : Object.values(value);
  return ('$typeName' in value ? 1 : 0) + children.reduce<number>((sum, child) => sum + protoCount(child, seen), 0);
}

/**
 * What a server render hands to the RSC payload, approximated. It walks the element tree that a page
 * returns and calls each function component, as a server render does. It records every prop of every
 * element, also of a component that it cannot call (a client component that needs a hook), so a prop
 * that holds a secret is seen even when the component is opaque. A prop may be a Map, a Set, or an
 * element: all of them are walked. `protoMessages` counts the objects with a `$typeName`: a whole proto
 * message that was passed as a prop. An error that is not a hook error is thrown again.
 */
export async function flightOf(root: ReactNode): Promise<Flight> {
  const parts: string[] = [];
  let protoMessages = 0;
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
    parts.push(JSON.stringify(plain(rest, new Set())) ?? '');
    protoMessages += protoCount(rest, new Set());
    // An element in a prop (not in `children`) is part of the payload too: walk it.
    const inProps: ReactElement[] = [];
    elementsIn(rest, new Set(), inProps);
    for (const nested of inProps) await walk(nested);
    const type = element.type as unknown;
    if (typeof type === 'string' || type === REACT_FRAGMENT) return await walk(children as ReactNode);
    if (typeof type === 'function') {
      let out: unknown;
      try {
        out = await (type as (props: unknown) => unknown)(element.props);
      } catch (error) {
        if (!(error instanceof Error) || !HOOK_ERROR.test(error.message)) throw error;
        return await walk(children as ReactNode);
      }
      return await walk(out as ReactNode);
    }
    return await walk(children as ReactNode);
  }
  await walk(root);
  return { text: parts.join('\n'), protoMessages };
}
