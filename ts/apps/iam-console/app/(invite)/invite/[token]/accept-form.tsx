// SPDX-License-Identifier: Apache-2.0
'use client';

// The Accept button of the invite page (SMA-974 spec § 9.3). Its props are the action, the org name and the logout path, never the
// token: the action reads the token from a request header (plan D7). Accept is off while the action runs, so a
// double click runs one accept (Review Focus 4). Success is a full load of the node page, so the console layout
// reads the new membership. `relogin` reloads the page, which sends the person to the login and back here
// (Review Focus 5). Accept is off until hydration: a native POST before it sends `Origin: null` under the
// no-referrer policy, and Next aborts that action. A refusal of the invite shows its text and no Accept: a retry cannot change it.
import { useActionState, useEffect, type ReactElement } from 'react';
import { PRIMARY_BUTTON_CLASS, useHydrated } from '@paigasus/ui';
import { browserLocation } from './browser';
import { failureText, INVITE_COPY } from './copy';
import type { AcceptState } from './actions';
import { LogOutForm } from './log-out-form';

export function AcceptForm({
  action,
  orgName,
  logOutAction,
}: {
  readonly action: (previous: AcceptState, form: FormData) => Promise<AcceptState>;
  readonly orgName: string | null;
  readonly logOutAction: string;
}): ReactElement {
  const hydrated = useHydrated();
  const [state, formAction, pending] = useActionState(action, null);
  useEffect(() => {
    if (state === null) return;
    if (state.ok) browserLocation.assign(state.href);
    else if (state.reason === 'relogin') browserLocation.reload();
  }, [state]);

  if (state !== null && !state.ok && state.reason !== 'relogin' && state.reason !== 'generic') {
    return (
      <>
        <p role="alert" className="text-destructive text-sm">
          {failureText(state.reason, { orgName })}
        </p>
        {state.reason === 'invitation-email-mismatch' ? <LogOutForm action={logOutAction} /> : null}
      </>
    );
  }
  return (
    <form action={formAction} className="flex flex-col items-end gap-3">
      {state !== null && !state.ok && state.reason === 'generic' ? (
        <p role="alert" className="text-destructive self-stretch text-sm">
          {INVITE_COPY.generic}
        </p>
      ) : null}
      <button type="submit" className={PRIMARY_BUTTON_CLASS} disabled={!hydrated || pending || state?.ok === true || (state !== null && !state.ok && state.reason === 'relogin')}>
        {INVITE_COPY.accept}
      </button>
    </form>
  );
}
