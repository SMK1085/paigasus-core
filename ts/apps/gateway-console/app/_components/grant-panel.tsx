// SPDX-License-Identifier: Apache-2.0
//
// The "Grants" panel of one model (SMA-1019 spec § 5.3): the teams and projects that have a grant,
// "Revoke" on each one, and a form that adds a grant. CLIENT component. ./model-panel.tsx renders it
// when the person opens it, so nothing loads before that.
//
// IT LOADS with an action, when it opens and after each write. Each load has a number, and only the
// answer of the last number is kept, so an old answer cannot replace a newer one. A closed panel
// keeps no answer. A load that failed shows its error, never "no grants".
//
// A RELOAD CAN CHANGE THE FORM. A typed PRN is used only while its field shows. A refused "Grant"
// shows at its field, and in the result region when that field is not there.
//
// MESSAGES (SMA-1107 spec § 3.1, § 5). "Grant" keeps the form, so its text stays in the result
// region. "Revoke" removes its row, so it asks in ONE ConfirmDialog of the panel and shows a toast.
//
// ONE WRITE AT A TIME, run as ./panel-action.tsx says. The write and the next load are one piece of
// work, so no second write starts from a list that is old.
//
// THE FOCUS (./focus.ts) goes into the panel after its first load: to the first field, else to the
// message of a failed load, else to the heading. The panel takes the focus only on the mount that
// follows the click on "Grants". A change of the grouping mounts the panel again. It then loads its
// list again and leaves the focus where it is.
'use client';

import { startTransition, useCallback, useEffect, useId, useRef, useState, type FormEvent, type ReactElement } from 'react';
import { Button, ConfirmDialog, Input, SubmitButton, useToast } from '@paigasus/ui';
import { MODELS_COPY } from '../(console)/models/copy';
import type { GrantChangeState, GrantPanelData, GranteeChoice, WriteFailure } from '../(console)/models/view';
import { FIRST_FIELD, errorTarget, useFocusRequest, type FocusTarget } from './focus';
import { FormError } from './form-error';
import { ResultMessage, messageOf, runAction, useOneAction, type PanelResult } from './panel-action';

type ChangeAction = (previous: GrantChangeState, form: FormData) => Promise<GrantChangeState>;

export type GrantActions = {
  readonly load: (input: { readonly scopePrn: string; readonly modelId: string }) => Promise<GrantPanelData>;
  readonly put: ChangeAction;
  readonly remove: ChangeAction;
};

/** The shape of a PRN only: prn:partition:service:region:account:resource. IAM decides the rest. */
const PRN_SHAPE = /^prn:[^:\s]+:[^:\s]+:[^:\s]*:[^:\s]*:\S+$/;

/** As the select of ./model-form.tsx. */
const SELECT_CLASS = 'border-input rounded-pgs max-w-full border px-2 py-1 text-sm';

/** The answer of the last load. null before the first one, and 'unreached' for a rejected action. */
type Loaded = GrantPanelData | 'unreached' | null;

/** Which field the person used last: the list, or the PRN field. */
type Field = 'choice' | 'prn';
type AddFailure = { readonly field: Field; readonly failure: WriteFailure | null; readonly text: string | null };

/** The revoke question. The grantee stays here while the dialog closes. */
type Question = { readonly open: boolean; readonly entry: GranteeChoice; readonly failure: WriteFailure | null } | null;

function Choices({ choices }: { readonly choices: readonly GranteeChoice[] }): ReactElement {
  const group = (kind: GranteeChoice['kind'], label: string): ReactElement | null => {
    const entries = choices.filter((choice) => choice.kind === kind);
    if (entries.length === 0) return null;
    return (
      <optgroup label={label}>
        {entries.map((choice) => (
          <option key={choice.prn} value={choice.prn}>
            {choice.label}
          </option>
        ))}
      </optgroup>
    );
  };
  return (
    <>
      <option value="">{MODELS_COPY.selectGrantee}</option>
      {group('team', MODELS_COPY.granteeTeams)}
      {group('project', MODELS_COPY.granteeProjects)}
    </>
  );
}

export function GrantPanel({
  scopePrn,
  modelId,
  modelName,
  actions,
  onClose,
  takeFocus,
}: {
  readonly scopePrn: string;
  readonly modelId: string;
  readonly modelName: string;
  readonly actions: GrantActions;
  readonly onClose: () => void;
  /** True one time after the click that opens the panel, and false after that. */
  readonly takeFocus: () => boolean;
}): ReactElement {
  // The first function is kept: a refresh of the page can give a new reference to the same action,
  // and that must not start one more load.
  const [load] = useState(() => actions.load);
  const [loaded, setLoaded] = useState<Loaded>(null);
  const [choice, setChoice] = useState('');
  const [prn, setPrn] = useState('');
  const [addFailure, setAddFailure] = useState<AddFailure | null>(null);
  const [result, setResult] = useState<PanelResult>(null);
  const { busy, run } = useOneAction();
  const toast = useToast();
  /** The action that runs, so only its button shows that it waits. */
  const [running, setRunning] = useState('');
  const [question, setQuestion] = useState<Question>(null);
  /** The "Revoke" button that asked, and true after its grant was removed. */
  const revokeButtonRef = useRef<HTMLButtonElement | null>(null);
  const revokedRef = useRef(false);
  const loadNumberRef = useRef(0);
  const requestFocus = useFocusRequest(!busy && loaded !== null);
  const panelRef = useRef<HTMLElement>(null);
  const headingRef = useRef<HTMLHeadingElement>(null);
  const resultRef = useRef<HTMLDivElement>(null);
  const submitRef = useRef<HTMLButtonElement>(null);
  const id = useId();

  const reload = useCallback(async (): Promise<void> => {
    loadNumberRef.current += 1;
    const number = loadNumberRef.current;
    let answer: Loaded;
    try {
      answer = await load({ scopePrn, modelId });
    } catch {
      answer = 'unreached';
    }
    if (loadNumberRef.current === number) setLoaded(answer);
  }, [load, scopePrn, modelId]);

  useEffect(() => {
    void reload();
    return () => {
      // A load that runs now keeps no answer.
      loadNumberRef.current += 1;
    };
  }, [reload]);

  /** Where the focus goes when the panel has loaded. */
  const landing = useCallback<FocusTarget>(
    () => panelRef.current?.querySelector<HTMLElement>(FIRST_FIELD) ?? panelRef.current?.querySelector<HTMLElement>('[data-form-message]') ?? headingRef.current,
    [],
  );

  // The person opened the panel, and the control that did it still has the focus. A later mount takes
  // no focus. In StrictMode the first run of the effect makes the request, and the hook keeps it.
  // The first function is kept, as for `load`: each render of the parent gives a new one.
  const [takeFirstFocus] = useState(() => takeFocus);
  useEffect(() => {
    if (takeFirstFocus()) requestFocus(landing);
  }, [takeFirstFocus, requestFocus, landing]);

  const answer = loaded !== null && loaded !== 'unreached' && loaded.ok ? loaded : null;
  const held = new Set(answer?.granted.map((entry) => entry.prn));
  const choices = answer?.choices.filter((entry) => !held.has(entry.prn)) ?? [];
  /** A reload can take the selected node out of the list. */
  const selected = choices.some((entry) => entry.prn === choice) ? choice : '';
  /** The fields of the form that show now. */
  const shows: Readonly<Record<Field, boolean>> = {
    choice: answer !== null && (!answer.complete || choices.length > 0),
    prn: answer !== null && !answer.complete,
  };

  const start = (name: string) => (): void => {
    setRunning(name);
    setResult(null);
    setAddFailure(null);
    // Here, not in the work: an update in the work is part of the transition, so it shows only at the end.
    setQuestion((current) => (current === null ? null : { ...current, failure: null }));
  };

  function formOf(granteePrn: string): FormData {
    const form = new FormData();
    form.set('modelId', modelId);
    form.set('granteePrn', granteePrn);
    return form;
  }

  function add(event: FormEvent): void {
    event.preventDefault();
    const typed = shows.prn ? prn.trim() : '';
    const field: Field = typed === '' ? 'choice' : 'prn';
    const granteePrn = field === 'prn' ? typed : selected;
    if (granteePrn === '') {
      setResult(null);
      setAddFailure({ field: 'choice', failure: null, text: answer?.complete === false ? MODELS_COPY.noGranteeOrPrn : MODELS_COPY.noGrantee });
      return;
    }
    if (field === 'prn' && !PRN_SHAPE.test(granteePrn)) {
      setResult(null);
      setAddFailure({ field, failure: null, text: MODELS_COPY.prnShape });
      return;
    }
    const from = document.activeElement;
    run(start('add'), async () => {
      const state = await runAction(actions.put, formOf(granteePrn));
      if (state === null) return;
      if (state.ok) {
        setChoice('');
        setPrn('');
        setResult({ kind: 'done', message: MODELS_COPY.grantAdded });
      }
      await reload();
      // The refusal shows after the reload, because the action runs until then. `startTransition` makes it
      // show in the commit that ends the pending state, so the form is enabled then.
      if (!state.ok) {
        startTransition(() => {
          // An unknown result is not at the field: the form goes away when the grant was made after all.
          if (state.unknownResult === true) setResult({ kind: 'failed', failure: state });
          else setAddFailure({ field, failure: state, text: null });
        });
      }
      // A refusal goes to its field. A success goes back to "Grant", which a full list does not have.
      if (state.ok) requestFocus(() => submitRef.current ?? resultRef.current, from);
      else requestFocus(() => (state.unknownResult === true ? resultRef.current : (errorTarget(panelRef.current) ?? resultRef.current)), from);
    });
  }

  function revoke(entry: GranteeChoice): void {
    run(start('revoke'), async () => {
      const state = await runAction(actions.remove, formOf(entry.prn));
      if (state === null) return;
      if (state.ok) {
        revokedRef.current = true;
        setQuestion((current) => (current === null ? null : { ...current, open: false }));
        toast(MODELS_COPY.grantRemoved);
      }
      await reload();
      if (state.ok) return;
      // The refusal shows after the reload, because the action runs until then. A state update after an
      // `await` is not part of the transition. `startTransition` makes the refusal show in the commit
      // that ends the pending state, so the dialog controls are enabled then.
      startTransition(() => {
        setQuestion((current) => (current === null ? null : { ...current, failure: state }));
      });
    });
  }

  const errorId = `${id}-error`;
  const invalid = (field: Field): { 'aria-invalid'?: true; 'aria-describedby'?: string } => (addFailure?.field === field ? { 'aria-invalid': true, 'aria-describedby': errorId } : {});
  const failureMessage = ({ failure, text }: AddFailure): ReactElement =>
    failure === null ? (
      <p role="alert" className="text-destructive text-sm">
        {text}
      </p>
    ) : (
      <FormError error={failure.error} message={messageOf(failure)} />
    );
  const error = (field: Field): ReactElement | null => (addFailure?.field === field ? <div id={errorId}>{failureMessage(addFailure)}</div> : null);

  function body(): ReactElement {
    if (loaded === null) {
      return (
        <p role="status" className="text-muted-foreground text-sm">
          {MODELS_COPY.grantsLoading}
        </p>
      );
    }
    if (loaded === 'unreached' || !loaded.ok) {
      return (
        <div className="flex flex-col items-start gap-2">
          <div tabIndex={-1} data-form-message>
            {loaded === 'unreached' ? (
              <p role="alert" className="text-destructive text-sm">
                {MODELS_COPY.grantsNotLoaded}
              </p>
            ) : (
              <FormError error={loaded.error} />
            )}
          </div>
          <Button
            onClick={() => {
              requestFocus(landing);
              setLoaded(null);
              void reload();
            }}
          >
            {MODELS_COPY.retryGrants}
          </Button>
        </div>
      );
    }

    const { granted, complete } = loaded;
    return (
      <>
        {granted.length === 0 ? (
          <p className="text-muted-foreground text-sm">{MODELS_COPY.noGrants}</p>
        ) : (
          <ul className="divide-border flex flex-col divide-y">
            {granted.map((entry) => (
              <li key={entry.prn} data-testid="grant-row" className="flex flex-wrap items-start gap-3 py-2">
                <span className="text-muted-foreground">{MODELS_COPY.granteeKind[entry.kind]}</span>
                <span className="font-medium break-all">{entry.label}</span>
                <Button
                  disabled={busy}
                  aria-label={MODELS_COPY.rowAction(MODELS_COPY.revokeGrant, entry.label)}
                  onClick={(event) => {
                    revokeButtonRef.current = event.currentTarget;
                    revokedRef.current = false;
                    setQuestion({ open: true, entry, failure: null });
                  }}
                >
                  {MODELS_COPY.revokeGrant}
                </Button>
              </li>
            ))}
          </ul>
        )}
        {complete && choices.length === 0 ? (
          <p className="text-muted-foreground text-sm">{MODELS_COPY.noGrantChoices}</p>
        ) : (
          <form aria-label={MODELS_COPY.addGrant} noValidate className="flex flex-col items-start gap-2" onSubmit={add}>
            <label htmlFor={`${id}-choice`} className="text-sm font-medium">
              {MODELS_COPY.granteeLabel}
            </label>
            <select
              id={`${id}-choice`}
              className={SELECT_CLASS}
              value={selected}
              disabled={busy}
              {...invalid('choice')}
              onChange={(event) => {
                setChoice(event.target.value);
                setPrn('');
              }}
            >
              <Choices choices={choices} />
            </select>
            {error('choice')}
            {complete ? null : (
              <>
                <p className="text-sm">{MODELS_COPY.grantsIncomplete}</p>
                <label htmlFor={`${id}-prn`} className="text-sm font-medium">
                  {MODELS_COPY.prnLabel}
                </label>
                <Input
                  id={`${id}-prn`}
                  type="text"
                  autoComplete="off"
                  value={prn}
                  disabled={busy}
                  {...invalid('prn')}
                  onChange={(event) => {
                    setPrn(event.target.value);
                    setChoice('');
                  }}
                />
                {error('prn')}
              </>
            )}
            <SubmitButton ref={submitRef} disabled={busy} pending={busy && running === 'add'}>
              {MODELS_COPY.addGrant}
            </SubmitButton>
          </form>
        )}
      </>
    );
  }

  return (
    <section ref={panelRef} aria-labelledby={`${id}-title`} className="border-input rounded-pgs flex w-full max-w-md flex-col gap-2 border p-3">
      <h3 ref={headingRef} tabIndex={-1} id={`${id}-title`} className="font-semibold break-all">
        {MODELS_COPY.grantsTitle(modelName)}
      </h3>
      <p className="text-muted-foreground text-sm">{MODELS_COPY.grantsTeamNote}</p>
      <div ref={resultRef} tabIndex={-1} data-testid="grant-result" className="flex flex-col gap-2 wrap-anywhere">
        <ResultMessage result={result} />
        {addFailure === null || shows[addFailure.field] ? null : failureMessage(addFailure)}
      </div>
      {body()}
      <Button onClick={onClose}>{MODELS_COPY.closeGrants}</Button>
      {question === null ? null : (
        <ConfirmDialog
          data-testid="revoke-grant"
          open={question.open}
          onOpenChange={(next) => {
            setQuestion((current) => (current === null ? null : { ...current, open: next }));
          }}
          title={MODELS_COPY.revokeGrantTitle}
          description={MODELS_COPY.revokeGrantQuestion(question.entry.label)}
          confirmLabel={MODELS_COPY.confirmRevokeGrant}
          pending={busy && running === 'revoke'}
          error={question.failure === null ? undefined : <ResultMessage result={{ kind: 'failed', failure: question.failure }} />}
          onConfirm={() => {
            revoke(question.entry);
          }}
          onCloseAutoFocus={(event) => {
            // After a revoke the row and its button are gone, so the focus goes to the result region.
            if (!revokedRef.current && revokeButtonRef.current?.isConnected === true) return;
            event.preventDefault();
            resultRef.current?.focus();
          }}
        />
      )}
    </section>
  );
}
