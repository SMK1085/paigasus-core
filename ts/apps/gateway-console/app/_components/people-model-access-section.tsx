// SPDX-License-Identifier: Apache-2.0
//
// The body of "Model access for people" (SMA-676 spec § 4.4, § 5): the holders table with a Revoke
// per row, the candidate combobox with a Grant button, the empty states, the read-only note and the
// truncation lines. CLIENT component. Every submit control renders only after hydration (the rule of
// service-account-section.tsx). Each form shows its own error; a success revalidates the page, and
// the revalidated render moves the person between the two lists.
//
// STATE ACROSS A REVALIDATED RENDER. A `revalidatePath` follows every grant and revoke result, an
// error included (../(console)/people-model-access/actions.ts). React reconciles the refreshed
// server tree into the SAME client component instances where their key is unchanged, so a
// result survives that reconciliation. `GrantForm` is keyed by the candidate set: a failed grant
// leaves the candidates unchanged, so the key, and the error, stay; a SUCCESSFUL grant removes the
// chosen person from the candidates, changes the key, and the next form starts fresh with no error.
//
// REVOKE (SMA-1107 spec § 5). The section holds ONE ConfirmDialog, outside the table, so it stays
// when the row goes away. A refusal stays in the dialog. A success closes it and shows a toast.
//
// SORT, FILTER AND GROUPING (spec § 9) only while the list is complete: a cut list has none of them.
// ./people-holder-table.tsx defines the columns.
'use client';

import { startTransition, useActionState, useRef, useState, type ReactElement } from 'react';
import { Combobox, ConfirmDialog, SubmitButton, useHydrated, useToast } from '@paigasus/ui';
import { DataTable } from '@paigasus/ui/data-table';
import type { ActionState } from '@paigasus/console-core';
import { PEOPLE_COPY, type CandidateView, type HolderRowView, type PeopleModelAccessActions, type PeopleModelAccessOk } from '../(console)/people-model-access/view';
import type { WriteFailure } from '../(console)/models/view';
import { FormError } from './form-error';
import { messageOf, runAction, useOneAction } from './panel-action';
import { peopleHolderTable } from './people-holder-table';

/** The revoke question. The row stays here while the dialog closes, so its text does not change. */
type Question = { readonly open: boolean; readonly row: HolderRowView; readonly failure: WriteFailure | Extract<ActionState, { ok: false }> | null } | null;

function GrantForm({ orgPrn, candidates, grant }: { readonly orgPrn: string; readonly candidates: readonly CandidateView[]; readonly grant: PeopleModelAccessActions['grant'] }): ReactElement {
  const [principalPrn, setPrincipalPrn] = useState('');
  const [state, formAction, pending] = useActionState(grant, null);
  return (
    <form action={formAction} aria-label={PEOPLE_COPY.grant} data-testid="people-grant-form" className="flex max-w-xl flex-col gap-3">
      <input type="hidden" name="orgPrn" value={orgPrn} />
      <input type="hidden" name="principalPrn" value={principalPrn} />
      <Combobox
        items={candidates.map((candidate) => ({ value: candidate.principalPrn, label: candidate.principalPrn }))}
        value={principalPrn}
        onValueChange={setPrincipalPrn}
        placeholder={PEOPLE_COPY.choose}
      />
      <SubmitButton disabled={principalPrn === ''} pending={pending}>
        {PEOPLE_COPY.grant}
      </SubmitButton>
      <FormError error={state?.ok === false ? state.error : null} />
    </form>
  );
}

export function PeopleModelAccessSection({ view, actions }: { readonly view: PeopleModelAccessOk; readonly actions: PeopleModelAccessActions }): ReactElement {
  const hydrated = useHydrated();
  const toast = useToast();
  const { busy, run } = useOneAction();
  const [question, setQuestion] = useState<Question>(null);
  /** The "Revoke" button that asked, and true after its grant was removed. */
  const revokeButtonRef = useRef<HTMLButtonElement | null>(null);
  const revokedRef = useRef(false);
  const rootRef = useRef<HTMLDivElement>(null);

  function ask(row: HolderRowView, button: HTMLButtonElement): void {
    revokeButtonRef.current = button;
    revokedRef.current = false;
    setQuestion({ open: true, row, failure: null });
  }

  function revoke(row: HolderRowView): void {
    const form = new FormData();
    form.set('principalPrn', row.principalPrn);
    form.set('orgPrn', view.orgPrn);
    form.set('grantId', row.grantId);
    run(
      () => {
        setQuestion((current) => (current === null ? null : { ...current, failure: null }));
      },
      async () => {
        const state = await runAction(actions.revoke, form);
        if (state === null) return;
        if (state.ok) {
          revokedRef.current = true;
          setQuestion((current) => (current === null ? null : { ...current, open: false }));
          toast(PEOPLE_COPY.revoked);
        } else {
          // A state update after an `await` is not part of the transition. `startTransition` makes the
          // refusal show in the commit that ends the pending state, so the dialog controls are enabled then.
          startTransition(() => {
            setQuestion((current) => (current === null ? null : { ...current, failure: state }));
          });
        }
      },
    );
  }

  return (
    <div ref={rootRef} tabIndex={-1} className="flex flex-col gap-3">
      {view.readOnly ? (
        <p data-testid="people-read-only" className="text-muted-foreground text-sm">
          {PEOPLE_COPY.readOnly}
        </p>
      ) : null}
      <DataTable
        table={peopleHolderTable}
        rows={view.holders}
        label={PEOPLE_COPY.title}
        context={{ canRevoke: view.flags.canRevoke, busy, onRevoke: ask }}
        empty={{ title: PEOPLE_COPY.noHolders }}
        mode={{ kind: 'complete', truncated: view.flags.grantsTruncated, pageSize: view.holders.length, filterLabel: PEOPLE_COPY.filter, groupLabel: PEOPLE_COPY.groupPeople }}
      />
      {view.flags.grantsTruncated ? (
        <p data-testid="people-grants-truncated" className="text-muted-foreground text-sm">
          {PEOPLE_COPY.grantsTruncated}
        </p>
      ) : null}
      {view.flags.membersTruncated ? (
        <p data-testid="people-members-truncated" className="text-muted-foreground text-sm">
          {PEOPLE_COPY.membersTruncated}
        </p>
      ) : null}
      {view.candidates.length === 0 ? (
        <p className="text-muted-foreground text-sm">{PEOPLE_COPY.noCandidates}</p>
      ) : view.flags.canGrant && hydrated ? (
        // Keyed by the candidate set: after a grant the page revalidates, the chosen person leaves the
        // set, and a fresh form starts with no choice.
        <GrantForm key={view.candidates.map((candidate) => candidate.principalPrn).join(' ')} orgPrn={view.orgPrn} candidates={view.candidates} grant={actions.grant} />
      ) : null}
      {question === null ? null : (
        <ConfirmDialog
          data-testid="revoke-model-access"
          open={question.open}
          onOpenChange={(next) => {
            setQuestion((current) => (current === null ? null : { ...current, open: next }));
          }}
          title={PEOPLE_COPY.revokeTitle}
          description={PEOPLE_COPY.revokeQuestion(question.row.principalPrn)}
          confirmLabel={PEOPLE_COPY.revoke}
          pending={busy}
          error={question.failure === null ? undefined : <FormError error={question.failure.error} message={'unknownResult' in question.failure ? messageOf(question.failure) : undefined} />}
          onConfirm={() => {
            revoke(question.row);
          }}
          onCloseAutoFocus={(event) => {
            // After a revoke the row and its button are gone, so the focus goes to the section.
            if (!revokedRef.current && revokeButtonRef.current?.isConnected === true) return;
            event.preventDefault();
            rootRef.current?.focus();
          }}
        />
      )}
    </div>
  );
}
