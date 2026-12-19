// SPDX-License-Identifier: Apache-2.0
'use client';

// The progress of a replayed event (SMA-799 Task 11). The poller asks the action every 3 seconds, at most
// 40 times, one request at a time. It stops on done, dead, a failure, the limit and unmount. A hidden tab
// does not ask. The rules live in progress-poller.ts, which a test drives with fake timers.
//
// The row stays on the page with its progress although the filter is `dead`, until the user reloads.
import { useEffect, useState, type ReactElement } from 'react';
import { Link } from '@paigasus/ui';
import { eventProgressAction } from '../(console)/orgs/[org]/inboxes/[inbox]/actions';
import type { EventProgress } from '../(console)/orgs/[org]/inboxes/[inbox]/state';
import { SignInAgain } from './error-reference';
import { startPoller, type PollerEnv } from './progress-poller';
import { REPLAY_COPY, waitsForOwnerText, waitsForYouText } from './replay-copy';

const browserEnv: PollerEnv = {
  setTimeout: (callback, ms) => window.setTimeout(callback, ms),
  clearTimeout: (handle) => {
    window.clearTimeout(handle as number);
  },
  hidden: () => document.hidden,
  onVisible: (callback) => {
    const listener = (): void => {
      if (!document.hidden) callback();
    };
    document.addEventListener('visibilitychange', listener);
    return () => {
      document.removeEventListener('visibilitychange', listener);
    };
  },
};

type View = { readonly progress: EventProgress | null; readonly limit: boolean };

export function ReplayProgress({
  inboxPrn,
  eventId,
  initialWaiting,
  owner,
  approvalsHref,
  reloadHref,
  returnTo,
}: {
  readonly inboxPrn: string;
  readonly eventId: string;
  readonly initialWaiting: boolean;
  readonly owner: boolean;
  readonly approvalsHref: string;
  readonly reloadHref: string;
  readonly returnTo: string;
}): ReactElement {
  const [view, setView] = useState<View>({ progress: null, limit: false });

  useEffect(() => {
    const poller = startPoller<EventProgress>({
      ask: () => eventProgressAction(inboxPrn, eventId),
      isFinal: (result) => result.kind !== 'pending',
      onResult: (progress) => {
        setView({ progress, limit: false });
      },
      // A thrown action (a network error) is a failure, not an endless loop.
      onFailure: () => {
        setView({ progress: { kind: 'failure', relogin: false }, limit: false });
      },
      onLimit: () => {
        setView((previous) => ({ ...previous, limit: true }));
      },
      env: browserEnv,
    });
    return poller.stop;
  }, [inboxPrn, eventId]);

  const progress = view.progress;
  const waiting = progress !== null && progress.kind !== 'failure' ? progress.waitingOnApproval : initialWaiting;
  return (
    <div className="flex flex-col gap-1 text-sm" data-testid="replay-progress" data-kind={progress === null ? 'pending' : progress.kind}>
      <p role="status" data-testid="replay-progress-text">
        {progress === null || progress.kind === 'pending' ? REPLAY_COPY.progress.pending : null}
        {progress?.kind === 'done' ? REPLAY_COPY.progress.done : null}
        {progress?.kind === 'dead' ? REPLAY_COPY.progress.dead : null}
        {progress?.kind === 'failure' ? (progress.relogin ? REPLAY_COPY.progress.relogin : REPLAY_COPY.progress.failure) : null}
      </p>
      {waiting && progress?.kind !== 'done' ? <p>{REPLAY_COPY.waitsOnApproval}</p> : null}
      {progress?.kind === 'done' && progress.runStatus !== null ? (
        <p data-testid="replay-run-status">
          Run status: <code>{progress.runStatus}</code>
        </p>
      ) : null}
      {progress?.kind === 'done' && progress.openApprovals > 0 ? (
        <p data-testid="replay-approvals">
          {owner ? waitsForYouText(progress.openApprovals) : waitsForOwnerText(progress.openApprovals)}
          {owner ? (
            <>
              {'. '}
              <Link prefetch={false} href={approvalsHref} className="underline">
                {REPLAY_COPY.progress.approvalsLink}
              </Link>
            </>
          ) : null}
        </p>
      ) : null}
      {progress?.kind === 'failure' && progress.relogin ? <SignInAgain returnTo={returnTo} /> : null}
      {view.limit || progress?.kind === 'dead' || (progress?.kind === 'failure' && !progress.relogin) ? (
        <p>
          {view.limit ? `${REPLAY_COPY.progress.limit} ` : null}
          <Link prefetch={false} href={reloadHref} className="underline" data-testid="replay-reload">
            {REPLAY_COPY.progress.reload}
          </Link>
        </p>
      ) : null}
    </div>
  );
}
