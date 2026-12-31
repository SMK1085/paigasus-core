// SPDX-License-Identifier: Apache-2.0
'use client';

// Enable, disable and archive of an external agent (SMA-1041), each with a confirmation. The server page
// passes the Server Actions: a client module never imports one (SMA-976).
//
// use-external-change.ts holds the state of the dialog. After a success the focus goes to the button that
// opened the dialog, or after an archive to the heading of the section, because the buttons go away. The
// page mounts this component for an archived agent too, with no button, so the message of an old page
// stays through the refresh.
import { useState, type ReactElement } from 'react';
import { Button, ConfirmDialog } from '@paigasus/ui';
import type { archiveExternalAgentAction, setExternalAgentEnabledAction } from '../(console)/orgs/[org]/agents/external/actions';
import type { ChangeExternalResult } from '../(console)/orgs/[org]/agents/external/external-state';
import { ExternalChangeOutcome } from './external-agent-change-view';
import { EXTERNAL_CHANGE_COPY, staleText, type ExternalChange } from './external-copy';
import { Untrusted } from './untrusted';
import { focusHeading, useExternalChange } from './use-external-change';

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

function focusAfter(change: ExternalChange, trigger: HTMLElement | null): void {
  if (change !== 'archive' && trigger?.isConnected === true) {
    trigger.focus();
    return;
  }
  focusHeading('external-agent-registration');
}

export function ExternalAgentActions(props: ExternalAgentActionsProps): ReactElement {
  /** The version when the dialog opened. The host then refuses to enable a state that the user did not see. */
  const [version, setVersion] = useState(props.version);
  const { hydrated, pending, open, change, outcome, message, messageRef, begin, close, confirm, closed } = useExternalChange<ExternalChange, ChangeExternalResult>({
    initial: 'disable',
    call: (name) => {
      if (name === 'archive') return props.archiveAction(props.agentPrn);
      // A disable has no version, so it works at once, also after a change of another admin.
      if (name === 'disable') return props.setEnabledAction({ agentPrn: props.agentPrn, enabled: false });
      return props.setEnabledAction({ agentPrn: props.agentPrn, enabled: true, version });
    },
    doneText: (name) => EXTERNAL_CHANGE_COPY[name].done,
    staleText,
    focusAfter,
  });
  const changes: readonly ExternalChange[] = props.archived ? [] : [props.enabled ? 'disable' : 'enable', 'archive'];
  const copy = EXTERNAL_CHANGE_COPY[change];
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
              setVersion(props.version);
              begin(name, event.currentTarget);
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
        onConfirm={confirm}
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
