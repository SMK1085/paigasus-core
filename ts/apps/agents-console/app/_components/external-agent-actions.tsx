// SPDX-License-Identifier: Apache-2.0
'use client';

// Enable, disable and archive of an external agent (SMA-1041), each with a confirmation. The server page
// passes the Server Actions: a client module never imports one (SMA-976).
//
// After a success the dialog closes, a toast says what happened, the focus moves, then router.refresh()
// runs one time. The focus goes to the button that opened the dialog, or after an archive to the heading
// of the section, because the buttons go away. A refusal that says that this page is old (staleText) stays
// in the dialog. When the user closes it, the message shows on the page, gets the focus, and the page
// refreshes. The page mounts this component for an archived agent too, with no button, so that message
// stays through the refresh.
import { useRef, useState, useTransition, type ReactElement } from 'react';
import { useRouter } from 'next/navigation';
import { Button, ConfirmDialog, useHydrated, useToast } from '@paigasus/ui';
import type { archiveExternalAgentAction, setExternalAgentEnabledAction } from '../(console)/orgs/[org]/agents/external/actions';
import type { ChangeExternalResult } from '../(console)/orgs/[org]/agents/external/external-state';
import { closeFocus } from './bind-inbox-submit';
import { ExternalChangeOutcome } from './external-agent-change-view';
import { submitOnce } from './external-agent-submit';
import { EXTERNAL_CHANGE_COPY, staleText, type ExternalChange } from './external-copy';
import { Untrusted } from './untrusted';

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
  const toast = useToast();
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
  /** The change worked. */
  const doneRef = useRef(false);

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
  const copy = EXTERNAL_CHANGE_COPY[change];
  const confirm = (): void => {
    submitOnce<ChangeExternalResult>(lockRef, call, {
      run: startTransition,
      settle: (result) => {
        if (result.kind !== 'done') {
          const text = staleText(result);
          if (text !== null) refreshRef.current = true;
          // A state update after an `await` is not part of the transition. The second `startTransition`
          // makes the refusal show in the commit that ends the pending state, so the dialog controls are
          // enabled then.
          startTransition(() => {
            setOutcome(result);
            if (text !== null) setStale(text);
          });
          return false;
        }
        refreshRef.current = true;
        doneRef.current = true;
        // Called where the answer arrives, not in an effect.
        toast(copy.done);
        setOpen(false);
        return true;
      },
    });
  };
  const closed = (event: Event): void => {
    event.preventDefault();
    const done = doneRef.current;
    doneRef.current = false;
    closeFocus(refreshRef, {
      focusMessage: () => {
        if (!done) {
          messageRef.current?.focus();
          return;
        }
        if (change !== 'archive') {
          triggerRef.current?.focus();
          return;
        }
        const heading = document.querySelector<HTMLElement>('[data-testid="external-agent-registration"] h2');
        heading?.setAttribute('tabindex', '-1');
        heading?.focus();
      },
      focusTrigger: () => triggerRef.current?.focus(),
      refresh: () => {
        router.refresh();
      },
    });
  };
  return (
    <div className="flex flex-col items-start gap-2">
      <div className="flex gap-2">
        {changes.map((name) => (
          <Button
            key={name === 'archive' ? 'archive' : 'enabled'}
            disabled={!hydrated}
            aria-haspopup="dialog"
            data-testid={`external-agent-${name}`}
            onClick={(event) => {
              triggerRef.current = event.currentTarget;
              lockRef.current = false;
              refreshRef.current = false;
              doneRef.current = false;
              setChange(name);
              setOutcome(null);
              setMessage(null);
              setStale(null);
              setOpen(true);
            }}
          >
            {EXTERNAL_CHANGE_COPY[name].button}
          </Button>
        ))}
      </div>
      <ConfirmDialog
        data-testid="external-agent-confirm"
        open={open}
        onOpenChange={(next) => {
          // While a change runs, the dialog does not call this.
          if (!next) close();
        }}
        title={copy.title}
        description={copy.body}
        confirmLabel={copy.button}
        tone={change === 'enable' ? 'primary' : 'danger'}
        pending={pending}
        error={
          // Always mounted, so a screen reader announces the text that comes into it.
          <div role="alert" className="text-sm">
            <ExternalChangeOutcome outcome={outcome} returnTo={props.returnTo} />
          </div>
        }
        onConfirm={() => {
          setOutcome(null);
          confirm();
        }}
        onCloseAutoFocus={closed}
      >
        <p className="text-sm wrap-anywhere">
          Agent: <Untrusted>{props.label}</Untrusted>
        </p>
      </ConfirmDialog>
      {/* Always mounted, so a screen reader announces the text, and the focus has a place to go. */}
      <div ref={messageRef} tabIndex={-1} role="status" data-testid="external-agent-change-message">
        {message === null ? null : <p className="text-sm">{message}</p>}
      </div>
    </div>
  );
}
