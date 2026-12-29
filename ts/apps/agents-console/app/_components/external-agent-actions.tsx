// SPDX-License-Identifier: Apache-2.0
'use client';

// Enable, disable and archive of an external agent (SMA-1041), each with a confirmation. The server page
// passes the Server Actions: a client module never imports one (SMA-976).
//
// After a success the order is that of bind-inbox.tsx: the dialog closes, the message shows, the focus
// goes to the message, then router.refresh() runs one time. The page mounts this component for an archived
// agent too, with no button, so the message of an archive stays through the refresh. A refusal that says
// that this page is old (staleText) goes the same way when the user closes the dialog.
import { useRef, useState, useTransition, type ReactElement } from 'react';
import { useRouter } from 'next/navigation';
import { Dialog, DialogContent, SECONDARY_BUTTON_CLASS, useHydrated } from '@paigasus/ui';
import type { archiveExternalAgentAction, setExternalAgentEnabledAction } from '../(console)/orgs/[org]/agents/external/actions';
import type { ChangeExternalResult } from '../(console)/orgs/[org]/agents/external/external-state';
import { closeFocus } from './bind-inbox-submit';
import { ExternalChangeStep } from './external-agent-change-view';
import { submitOnce } from './external-agent-submit';
import { EXTERNAL_CHANGE_COPY, staleText, type ExternalChange } from './external-copy';

export type ExternalAgentActionsProps = {
  readonly setEnabledAction: typeof setExternalAgentEnabledAction;
  readonly archiveAction: typeof archiveExternalAgentAction;
  readonly agentPrn: string;
  readonly label: string;
  readonly version: string;
  readonly enabled: boolean;
  readonly archived: boolean;
  /** This page, for the sign-in link. */
  readonly returnTo: string;
};

export function ExternalAgentActions(props: ExternalAgentActionsProps): ReactElement {
  const router = useRouter();
  const hydrated = useHydrated();
  const [pending, startTransition] = useTransition();
  const [open, setOpen] = useState(false);
  // It stays after a close, so the text does not change while the dialog goes away.
  const [change, setChange] = useState<ExternalChange>('disable');
  const [outcome, setOutcome] = useState<ChangeExternalResult | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  /** The message of an answer that says that this page is old. A later answer of another kind keeps it. */
  const [stale, setStale] = useState<string | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const messageRef = useRef<HTMLDivElement>(null);
  const lockRef = useRef(false);
  /** The page must refresh when the dialog is gone. */
  const refreshRef = useRef(false);

  const call = (): Promise<ChangeExternalResult> => {
    if (change === 'archive') return props.archiveAction(props.agentPrn);
    // A disable has no version, so it works at once, also after a change of another admin.
    if (change === 'disable') return props.setEnabledAction({ agentPrn: props.agentPrn, enabled: false });
    return props.setEnabledAction({ agentPrn: props.agentPrn, enabled: true, version: props.version });
  };

  const close = (): void => {
    if (pending) return;
    setMessage(stale);
    setOpen(false);
  };

  const changes: readonly ExternalChange[] = props.archived ? [] : [props.enabled ? 'disable' : 'enable', 'archive'];
  return (
    <div className="flex flex-col items-start gap-2">
      <div className="flex gap-2">
        {changes.map((name) => (
          <button
            key={name === 'archive' ? 'archive' : 'enabled'}
            type="button"
            className={SECONDARY_BUTTON_CLASS}
            disabled={!hydrated}
            aria-haspopup="dialog"
            data-testid={`external-agent-${name}`}
            onClick={(event) => {
              triggerRef.current = event.currentTarget;
              lockRef.current = false;
              refreshRef.current = false;
              setChange(name);
              setOutcome(null);
              setMessage(null);
              setStale(null);
              setOpen(true);
            }}
          >
            {EXTERNAL_CHANGE_COPY[name].button}
          </button>
        ))}
      </div>
      <Dialog
        open={open}
        onOpenChange={(next) => {
          // While a change runs, Escape, the close button and a click outside do nothing.
          if (!next) close();
        }}
      >
        <DialogContent
          closeDisabled={pending}
          onCloseAutoFocus={(event) => {
            event.preventDefault();
            closeFocus(refreshRef, {
              focusMessage: () => messageRef.current?.focus(),
              focusTrigger: () => triggerRef.current?.focus(),
              refresh: () => {
                router.refresh();
              },
            });
          }}
        >
          <ExternalChangeStep
            change={change}
            label={props.label}
            outcome={outcome}
            busy={pending}
            returnTo={props.returnTo}
            onCancel={() => {
              close();
            }}
            onConfirm={() => {
              submitOnce<ChangeExternalResult>(lockRef, call, {
                run: startTransition,
                settle: (result) => {
                  if (result.kind !== 'done') {
                    setOutcome(result);
                    const text = staleText(result);
                    if (text !== null) {
                      setStale(text);
                      refreshRef.current = true;
                    }
                    return false;
                  }
                  refreshRef.current = true;
                  setMessage(EXTERNAL_CHANGE_COPY[change].done);
                  setOpen(false);
                  return true;
                },
              });
            }}
          />
        </DialogContent>
      </Dialog>
      {/* Always mounted, so a screen reader announces the text, and the focus has a place to go. */}
      <div ref={messageRef} tabIndex={-1} role="status" data-testid="external-agent-change-message">
        {message === null ? null : <p className="text-sm">{message}</p>}
      </div>
    </div>
  );
}
