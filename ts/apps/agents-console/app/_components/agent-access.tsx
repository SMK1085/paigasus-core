// SPDX-License-Identifier: Apache-2.0
'use client';

// The access card of an external agent (SMA-1073): who has the role `agent_user`, the dialog that gives it,
// and the dialog that removes it. The server page passes the Server Actions: a client module never imports
// one (SMA-976).
//
// use-external-change.ts holds the state of the dialog. The page mounts this card for an archived agent too,
// so a message stays through the refresh. A removal stays possible there: it only takes a right away.
//
// The browser sends the ids that the page shows. The commands check them, and IAM decides.
import { useRef, useState, type ReactElement } from 'react';
import { Button, ConfirmDialog, Link, SectionCard } from '@paigasus/ui';
import { DataTable } from '@paigasus/ui/data-table';
import type { AccessOk, AccessResult, AccessRow } from '../(console)/orgs/[org]/agents/external/access/access-state';
import type { grantAgentAccessAction, revokeAgentAccessAction, searchPeopleAction } from '../(console)/orgs/[org]/agents/external/access/actions';
import type { listBindableServiceAccountsAction } from '../(console)/orgs/[org]/agents/actions';
import type { ServiceAccountChoices } from '../(console)/orgs/[org]/agents/setup-state';
import { ACCESS_CHANGE_COPY, ACCESS_COPY, ACCESS_FORM_COPY, accessDoneMessage, accessDoneText, accessRefusalText, accessStaleText, REVOKE_WARNING, type AccessChange } from './agent-access-copy';
import { accountsOf, AgentAccessForm, chosenPrincipal, NO_ACCESS_CHOICE, type AccessChoice } from './agent-access-form';
import { accessTable } from './agent-access-table';
import { loadChoices } from './bind-inbox-submit';
import { PRESENTATION_COPY } from './error-copy';
import { CorrelationReference, SignInAgain } from './error-reference';
import { Untrusted } from './untrusted';
import { useExternalChange } from './use-external-change';

export type AgentAccessActions = {
  readonly grant: typeof grantAgentAccessAction;
  readonly revoke: typeof revokeAgentAccessAction;
  readonly searchPeople: typeof searchPeopleAction;
  readonly listServiceAccounts: typeof listBindableServiceAccountsAction;
};

export type AgentAccessProps = {
  readonly view: AccessOk;
  readonly actions: AgentAccessActions;
  readonly orgId: string;
  readonly agentPrn: string;
  readonly label: string;
  readonly enabled: boolean;
  readonly archived: boolean;
  /** The Members page of the organization in the IAM console. */
  readonly membersHref: string;
  /** This page, for the sign-in link. */
  readonly returnTo: string;
};

function Refusal({ outcome, missing, returnTo }: { readonly outcome: AccessResult | null; readonly missing: string | null; readonly returnTo: string }): ReactElement | null {
  if (missing !== null) return <p>{missing}</p>;
  if (outcome === null || outcome.kind === 'done') return null;
  if (outcome.kind === 'relogin') {
    return (
      <>
        <p>
          {PRESENTATION_COPY.relogin.title}. {PRESENTATION_COPY.relogin.body}
        </p>
        <SignInAgain returnTo={returnTo} />
      </>
    );
  }
  return (
    <>
      <p>{accessRefusalText(outcome)}</p>
      <CorrelationReference id={outcome.kind === 'failure' ? outcome.correlationId : null} />
    </>
  );
}

/** The heading of the card gets the focus when the button is gone, or goes away with the row after the refresh. */
function focusAfter(change: AccessChange, trigger: HTMLElement | null): void {
  if (change === 'grant' && trigger?.isConnected === true) {
    trigger.focus();
    return;
  }
  const heading = document.querySelector<HTMLElement>('[data-testid="external-agent-access"] h2');
  heading?.setAttribute('tabindex', '-1');
  heading?.focus();
}

export function AgentAccess(props: AgentAccessProps): ReactElement {
  const { view, actions, agentPrn } = props;
  const [choice, setChoice] = useState<AccessChoice>(NO_ACCESS_CHOICE);
  const [choices, setChoices] = useState<ServiceAccountChoices | null>(null);
  /** The text for a choice that names no principal. */
  const [missing, setMissing] = useState<string | null>(null);
  /** The user changed the choice after the last answer, so its text is not about the current choice. */
  const [edited, setEdited] = useState(false);
  /** The row of the removal, as it was when the dialog opened. A refresh does not change it. */
  const [row, setRow] = useState<AccessRow | null>(null);
  /** The number of the latest opening, so a late list of an earlier one goes nowhere. */
  const openingRef = useRef(0);
  const chosen = chosenPrincipal(choice, accountsOf(choices));

  const { hydrated, pending, open, change, outcome, message, messageRef, begin, close, confirm, closed } = useExternalChange<AccessChange, AccessResult>({
    initial: 'grant',
    call: (name): Promise<AccessResult> => {
      if (name === 'grant') return chosen === null ? Promise.resolve({ kind: 'invalid' }) : actions.grant({ agentPrn, principalPrn: chosen.prn });
      if (row === null || row.grantId === null) return Promise.resolve({ kind: 'invalid' });
      return actions.revoke({ agentPrn, principalPrn: row.principalPrn, grantId: row.grantId });
    },
    doneText: (name, result) => accessDoneText(result, (name === 'grant' ? chosen?.name : row?.name) ?? ''),
    doneMessage: (name, result) => accessDoneMessage(result, (name === 'grant' ? chosen?.name : row?.name) ?? ''),
    staleText: accessStaleText,
    focusAfter,
  });

  const beginGrant = (trigger: HTMLButtonElement): void => {
    setChoice(NO_ACCESS_CHOICE);
    setChoices(null);
    setMissing(null);
    setEdited(false);
    const opening = ++openingRef.current;
    void loadChoices(actions.listServiceAccounts, props.orgId, (answer) => {
      if (openingRef.current === opening) setChoices(answer);
    });
    begin('grant', trigger);
  };
  const submit = (): void => {
    if (change === 'grant' && chosen === null) {
      setMissing(choice.kind === 'person' ? ACCESS_FORM_COPY.personMissing : ACCESS_FORM_COPY.otherMissing);
      return;
    }
    setEdited(false);
    confirm();
  };

  const copy = ACCESS_CHANGE_COPY[change];
  const notes = [
    ...(props.archived ? [ACCESS_COPY.archivedAgent] : props.enabled ? [] : [ACCESS_COPY.disabledAgent]),
    ...(view.readOnly ? [ACCESS_COPY.readOnly] : []),
    ...(view.truncated ? [ACCESS_COPY.truncated] : []),
    ...(view.organizationKnown ? [] : [ACCESS_COPY.organizationUnknown]),
  ];
  const give =
    view.canGrant && !props.archived ? (
      <Button
        disabled={!hydrated}
        aria-haspopup="dialog"
        data-testid="access-give"
        onClick={(event) => {
          beginGrant(event.currentTarget);
        }}
      >
        {ACCESS_COPY.give}
      </Button>
    ) : undefined;
  return (
    <SectionCard title={ACCESS_COPY.title} data-testid="external-agent-access" actions={give}>
      {/* Always mounted, so a screen reader announces the text, and the focus has a place to go. It is above the
          table, because the table can be long. */}
      <div ref={messageRef} tabIndex={-1} role="status" {...(message === null ? {} : { className: 'mb-4' })} data-testid="access-message">
        {message === null ? null : <p className="text-sm">{message}</p>}
      </div>
      <div className="flex flex-col gap-4">
        {notes.map((note) => (
          <p key={note} className="text-sm">
            {note}
          </p>
        ))}
        <DataTable
          table={accessTable}
          rows={view.rows}
          context={{
            canRevoke: view.canRevoke,
            enabled: hydrated,
            onRemove: (next, trigger) => {
              setRow(next);
              setMissing(null);
              setEdited(false);
              begin('revoke', trigger);
            },
          }}
          label={ACCESS_COPY.title}
          mode={{ kind: 'complete', truncated: view.truncated || !view.organizationKnown, filterLabel: ACCESS_COPY.filter }}
          empty={{ title: view.organizationKnown ? ACCESS_COPY.empty : ACCESS_COPY.emptyAtAgent, headingLevel: 3 }}
          data-testid="access-table"
        />
        <div className="text-muted-foreground flex flex-col items-start gap-1 text-sm">
          <p>{ACCESS_COPY.scopes}</p>
          <Link prefetch={false} href={props.membersHref} className="underline">
            {ACCESS_COPY.members}
          </Link>
          <p>{ACCESS_COPY.others}</p>
        </div>
        <ConfirmDialog
          data-testid="access-confirm"
          open={open}
          onOpenChange={(next) => {
            // While a change runs, the dialog does not call this.
            if (!next) close();
          }}
          title={copy.title}
          description={copy.body}
          confirmLabel={copy.confirm}
          tone={change === 'grant' ? 'primary' : 'danger'}
          pending={pending}
          error={
            // Always mounted, so a screen reader announces the text that comes into it.
            <div role="alert" className="text-sm">
              <Refusal outcome={edited ? null : outcome} missing={missing} returnTo={props.returnTo} />
            </div>
          }
          onConfirm={submit}
          {...(change === 'grant' ? { initialFocus: () => document.querySelector<HTMLElement>('[data-testid="access-confirm"] input[type="radio"]:checked') } : {})}
          onCloseAutoFocus={closed}
        >
          <div className="flex flex-col gap-1 text-sm wrap-anywhere">
            <p>
              Agent: <Untrusted>{props.label}</Untrusted>
            </p>
            {change === 'revoke' && row !== null ? (
              <>
                <p>
                  {row.principal === 'person' ? 'Person' : 'Service account'}: <Untrusted>{row.name}</Untrusted>
                </p>
                {row.atOrganization === false ? null : <p data-testid="access-revoke-warning">{REVOKE_WARNING[row.atOrganization === true ? 'has' : 'unknown']}</p>}
              </>
            ) : null}
          </div>
          {change === 'grant' ? (
            <AgentAccessForm
              orgId={props.orgId}
              search={actions.searchPeople}
              choice={choice}
              choices={choices}
              busy={pending}
              onChange={(next) => {
                setMissing(null);
                setEdited(true);
                setChoice((previous) => ({ ...previous, ...next }));
              }}
            />
          ) : null}
        </ConfirmDialog>
      </div>
    </SectionCard>
  );
}
