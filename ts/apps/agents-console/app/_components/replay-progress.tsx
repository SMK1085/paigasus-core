// SPDX-License-Identifier: Apache-2.0
'use client';

// The progress of a replayed event (SMA-799 Task 11). The poller asks the action every 3 seconds, at most
// 40 times, one request at a time. It stops on done, dead, a failure, the limit and unmount. A hidden tab
// does not ask. The rules live in progress-poller.ts, which a test drives with fake timers.
//
// The row stays on the page with its progress although the filter is `dead`, until the user reloads.
// The Reload links are plain anchors: a real document load, so no client state survives it.
//
// FOCUS AND ANNOUNCEMENT. The live region (role=status) is in replay-button.tsx and is mounted before
// this component. This component takes the focus when it mounts: a keyboard user lands on the progress.
import { useEffect, useRef, useState, type ReactElement } from 'react';
import { Link } from '@paigasus/ui';
import type { eventProgressAction } from '../(console)/orgs/[org]/inboxes/[inbox]/actions';
import type { EventProgress } from '../(console)/orgs/[org]/inboxes/[inbox]/state';
import { SignInAgain } from './error-reference';
import { startPoller, type PollerEnv } from './progress-poller';
import { openEventText, REPLAY_COPY, waitsForOwnerText, waitsForYouText } from './replay-copy';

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
  progressAction,
  inboxPrn,
  eventId,
  initialWaiting,
  owner,
  approvalsHref,
  reloadHref,
  moveHref,
  openEvent,
  returnTo,
}: {
  /** The Server Action that reads the progress. A server component passes it (SMA-976: no client module imports an action). */
  readonly progressAction: typeof eventProgressAction;
  readonly inboxPrn: string;
  readonly eventId: string;
  readonly initialWaiting: boolean;
  readonly owner: boolean;
  /** The link to the approvals of the inbox. `null`: the caller cannot decide an approval, so the page shows no link. */
  readonly approvalsHref: string | null;
  readonly reloadHref: string;
  /** The link after the limit and after a failed read: the event page in a list with the filter `dead`, else the page itself. */
  readonly moveHref: string;
  /** The move link goes to the event page, because the list filter can hide the event. */
  readonly openEvent: boolean;
  readonly returnTo: string;
}): ReactElement {
  const [view, setView] = useState<View>({ progress: null, limit: false });
  const rootRef = useRef<HTMLDivElement>(null);
  // The action of the first render. A new render of the page sends the same action as a new object, and a
  // new value here would start the poller again.
  const [ask] = useState(() => progressAction);

  useEffect(() => {
    rootRef.current?.focus();
  }, []);

  useEffect(() => {
    const poller = startPoller<EventProgress>({
      ask: () => ask(inboxPrn, eventId),
      isFinal: (result) => result.kind !== 'pending',
      isRetry: (result) => result.kind === 'failure' && result.retry === true,
      onResult: (progress) => {
        setView({ progress, limit: false });
      },
      // A thrown action (a network error) is tried again. After the last retry it is a failure, not an endless loop.
      onFailure: () => {
        setView({ progress: { kind: 'failure', relogin: false }, limit: false });
      },
      onLimit: () => {
        setView((previous) => ({ ...previous, limit: true }));
      },
      env: browserEnv,
    });
    return poller.stop;
  }, [ask, inboxPrn, eventId]);

  const { progress, limit } = view;
  const waiting = progress !== null && progress.kind !== 'failure' ? progress.waitingOnApproval : initialWaiting;
  const done = progress?.kind === 'done' ? progress : null;
  const count = done === null ? null : done.openApprovals;
  // The owner gets the link when a call waits, when the thread waits, and when the count is not known.
  const ownerLink = owner && ((done === null && waiting) || (done !== null && (count === null || count > 0)));
  const failed = progress?.kind === 'failure' && !progress.relogin;
  const moves = limit || failed;
  const reload = moves || progress?.kind === 'dead';
  return (
    <div ref={rootRef} tabIndex={-1} className="flex flex-col gap-1 text-sm" data-testid="replay-progress" data-kind={progress === null ? 'pending' : progress.kind}>
      <p data-testid="replay-progress-text">
        {progress === null || progress.kind === 'pending' ? (limit ? REPLAY_COPY.progress.pending : REPLAY_COPY.pending) : null}
        {progress?.kind === 'done' ? REPLAY_COPY.progress.done : null}
        {progress?.kind === 'dead' ? REPLAY_COPY.progress.dead : null}
        {progress?.kind === 'failure' ? (progress.relogin ? REPLAY_COPY.progress.relogin : openEventText(REPLAY_COPY.progress.failure, openEvent)) : null}
      </p>
      {waiting && progress?.kind !== 'done' ? <p>{REPLAY_COPY.waitsOnApproval}</p> : null}
      {done !== null && done.runStatus !== null ? (
        <p data-testid="replay-run-status">
          Run status: <code>{done.runStatus}</code>
        </p>
      ) : null}
      {done !== null && count !== null && count > 0 ? <p data-testid="replay-approvals">{owner ? waitsForYouText(count) : waitsForOwnerText(count)}</p> : null}
      {done !== null && count === null && owner ? <p data-testid="replay-approvals-unknown">{REPLAY_COPY.progress.approvalsUnknown}</p> : null}
      {ownerLink && approvalsHref !== null ? (
        <p data-testid="replay-approvals-link">
          <Link prefetch={false} href={approvalsHref} className="underline">
            {REPLAY_COPY.progress.approvalsLink}
          </Link>
        </p>
      ) : null}
      {progress?.kind === 'failure' && progress.relogin ? <SignInAgain returnTo={returnTo} /> : null}
      {reload ? (
        <p>
          {limit ? `${openEventText(REPLAY_COPY.progress.limit, openEvent)} ` : null}
          <a href={moves ? moveHref : reloadHref} className="underline" data-testid="replay-reload">
            {moves ? (openEvent ? REPLAY_COPY.openEvent : REPLAY_COPY.progress.reload) : REPLAY_COPY.progress.reload}
          </a>
        </p>
      ) : null}
    </div>
  );
}
