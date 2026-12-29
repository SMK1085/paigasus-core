// SPDX-License-Identifier: Apache-2.0
//
// Paths and small steps that the specs of the operator pages share.
import type { Page } from '@playwright/test';
import type { Harness } from './harness';
import { waitForHydration } from './hydration';
import { signIn, type SignedIn } from './login';
import { EVENT_ID, INBOX_A_ID, INBOX_B_ID } from './ops-world';
import { ORG_ID } from './ids';

export const ORG_PATH = `/agents/orgs/${ORG_ID}`;
export const INBOX_A_PATH = `${ORG_PATH}/inboxes/${INBOX_A_ID}`;
export const INBOX_B_PATH = `${ORG_PATH}/inboxes/${INBOX_B_ID}`;
export const EVENT_PATH = `${INBOX_A_PATH}/events/${EVENT_ID}`;
export const EVENTS_TAB_PATH = `${INBOX_A_PATH}?tab=events&status=dead`;
export const APPROVALS_TAB_PATH = `${INBOX_A_PATH}?tab=approvals`;
export const MEMORY_TAB_PATH = `${INBOX_A_PATH}?tab=memory`;
export const TIMERS_TAB_PATH = `${INBOX_A_PATH}?tab=timers`;
export const FAILED_TIMERS_PATH = `${INBOX_A_PATH}?tab=timers&timers=failed`;
export const ORG_APPROVALS_PATH = `${ORG_PATH}/approvals`;
export const AGENTS_PATH = `${ORG_PATH}/agents`;
export const INBOXES_PATH = `${ORG_PATH}/inboxes`;

/** Clicks an entry of the side menu. `exact`, because the "Agents" stat card is a link too. */
export async function openFromMenu(page: Page, label: string): Promise<void> {
  await page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: label, exact: true }).click();
}

/** The requests of one method that the fake host got, newest last. */
export function hostCalls(harness: Harness, method: string): readonly { readonly request: unknown; readonly authorization: string | null }[] {
  return harness.agents.operatorCalls.filter((call) => call.method === method);
}

/** Opens a page of the zone and waits for hydration. The user is signed in already. */
export async function open(page: Page, harness: Harness, path: string): Promise<void> {
  await page.goto(harness.url(path));
  await waitForHydration(page);
}

/** The recorded host requests for a replay: the flag of each. */
export function replayFlags(harness: Harness): boolean[] {
  return hostCalls(harness, 'ReplayInboxEvent').map((call) => (call.request as { confirmEndApproval: boolean }).confirmEndApproval);
}

/** The approval ids of the decisions that the host got, with their decision value. */
export function decisions(harness: Harness): { approvalId: string; inboxPrn: string; decision: number; authorization: string | null }[] {
  return hostCalls(harness, 'DecidePendingApproval').map((call) => {
    const request = call.request as { approvalId: string; inboxPrn: string; decision: number };
    return { approvalId: request.approvalId, inboxPrn: request.inboxPrn, decision: request.decision, authorization: call.authorization };
  });
}

/**
 * Signs in, then opens `path`, which may carry a query. `signIn` needs a path with no query, because it
 * compares the path of the page after the login redirect chain.
 */
export async function signInAt(page: Page, harness: Harness, path: string): Promise<SignedIn> {
  const signedIn = await signIn(page, harness, '/agents/overview');
  await open(page, harness, path);
  return signedIn;
}

/** What the fake host got in the memory writes: the path, the text, what the write expected, and the bearer. */
export function memoryPuts(harness: Harness): { path: string; content: string; expected: { case?: string; value?: unknown }; authorization: string | null }[] {
  return hostCalls(harness, 'PutMemoryFile').map((call) => {
    const request = call.request as { path: string; content: string; expected: { case?: string; value?: unknown } };
    return { path: request.path, content: request.content, expected: request.expected, authorization: call.authorization };
  });
}

/** The memory deletes that the fake host got: the path, the version and the bearer. */
export function memoryDeletes(harness: Harness): { path: string; version: string; authorization: string | null }[] {
  return hostCalls(harness, 'DeleteMemoryFile').map((call) => {
    const request = call.request as { path: string; version: string };
    return { path: request.path, version: request.version, authorization: call.authorization };
  });
}

/** The version that the fake host holds for a path now. */
export function versionOf(ops: { readonly memory: { files(): readonly { path: string; version: string }[] } }, path: string): string {
  const file = ops.memory.files().find((candidate) => candidate.path === path);
  if (file === undefined) throw new Error(`the fake host has no file at ${path}`);
  return file.version;
}

/** The timer changes that the fake host got: the method, the timer id and the bearer. */
export function timerChanges(harness: Harness): { method: string; timerId: string; authorization: string | null }[] {
  return harness.agents.operatorCalls
    .filter((call) => call.method === 'PauseTimer' || call.method === 'ResumeTimer' || call.method === 'CancelTimer')
    .map((call) => ({ method: call.method, timerId: (call.request as { timerId: string }).timerId, authorization: call.authorization }));
}
