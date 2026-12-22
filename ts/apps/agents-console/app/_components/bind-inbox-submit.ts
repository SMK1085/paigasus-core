// SPDX-License-Identifier: Apache-2.0
//
// The rules of the Bind inbox dialog (SMA-1001), with no React, so a test runs them with stubs.
// CLIENT-SAFE.
import type { BindInboxInput, BindInboxResult, BindTarget, ServiceAccountChoices } from '../(console)/orgs/[org]/agents/setup-state';

/** The choice in the dialog. `listed` is the account of the select, `other` the text of the PRN field. */
export type BindChoice = { readonly kind: 'me' | 'listed' | 'other'; readonly listed: string; readonly other: string };

/** What the action gets, or null when the choice names no principal. */
export function targetOf(choice: BindChoice): BindTarget | null {
  if (choice.kind === 'me') return { kind: 'me' };
  const prn = (choice.kind === 'listed' ? choice.listed : choice.other).trim();
  return prn === '' ? null : { kind: 'service-account', prn };
}

export type ContinueDeps = {
  readonly check: (prn: string) => Promise<boolean>;
  readonly run: (work: () => Promise<void>) => void;
  /** False when the user changed the choice or closed the dialog after the click. */
  readonly current: () => boolean;
  readonly missing: () => void;
  readonly invalid: () => void;
  readonly proceed: () => void;
};

/** Continue on the first step. The server reads a typed PRN first, because the grammar is there. */
export function continueBind(choice: BindChoice, deps: ContinueDeps): void {
  const target = targetOf(choice);
  if (target === null) {
    deps.missing();
    return;
  }
  if (choice.kind !== 'other' || target.kind !== 'service-account') {
    deps.proceed();
    return;
  }
  deps.run(async () => {
    let valid = true;
    try {
      valid = await deps.check(target.prn);
    } catch {
      // The browser lost the answer. The bind checks the PRN again.
    }
    if (!deps.current()) return;
    if (valid) deps.proceed();
    else deps.invalid();
  });
}

/** The principal as the second step names it. */
export function principalLabel(choice: BindChoice, callerName: string | null, choices: ServiceAccountChoices | null): string {
  if (choice.kind === 'me') return callerName ?? 'yourself';
  if (choice.kind === 'other') return choice.other.trim();
  const account = choices?.kind === 'ok' ? choices.accounts.find((entry) => entry.prn === choice.listed) : undefined;
  return account?.name ?? choice.listed;
}

export type BindDeps = {
  readonly action: (input: BindInboxInput) => Promise<BindInboxResult>;
  readonly run: (work: () => Promise<void>) => void;
  /** The result that the open dialog shows. */
  readonly show: (result: BindInboxResult | null) => void;
  /** Closes the dialog and sets the message of the page. */
  readonly succeed: (inboxId: string) => void;
};

/**
 * One call at a time: a ref locks the dialog at once, because the disabled button shows only after the
 * next render. After a success the lock stays, because the dialog takes a moment to close.
 */
export function submitBind(lock: { current: boolean }, input: BindInboxInput, deps: BindDeps): void {
  if (lock.current) return;
  lock.current = true;
  deps.show(null);
  deps.run(async () => {
    let result: BindInboxResult;
    try {
      result = await deps.action(input);
    } catch {
      // The browser lost the answer of the action. The host may have created the inbox.
      result = { kind: 'failure', failure: 'unknown', presentation: 'degraded', correlationId: null };
    }
    if (result.kind === 'bound') {
      deps.succeed(result.inboxId);
      return;
    }
    lock.current = false;
    deps.show(result);
  });
}

/**
 * Where the focus goes when the dialog is gone. After a success: the message, and then one refresh of the
 * page. Else: the button that opened the dialog.
 */
export function closeFocus(bound: { current: boolean }, deps: { readonly focusMessage: () => void; readonly focusTrigger: () => void; readonly refresh: () => void }): void {
  if (!bound.current) {
    deps.focusTrigger();
    return;
  }
  bound.current = false;
  deps.focusMessage();
  deps.refresh();
}

export async function loadChoices(listAction: (orgId: string) => Promise<ServiceAccountChoices>, orgId: string, show: (choices: ServiceAccountChoices) => void): Promise<void> {
  let choices: ServiceAccountChoices;
  try {
    choices = await listAction(orgId);
  } catch {
    choices = { kind: 'unavailable' };
  }
  show(choices);
}
