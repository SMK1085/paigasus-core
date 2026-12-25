// SPDX-License-Identifier: Apache-2.0
'use client';

// The error of a failed role save, held ABOVE the table rows (SMA-1001). The refresh after a save can
// remove the row or its actions: a role filter, a page boundary, or roles that the page cannot read. The
// dialog then unmounts, and an error that only the dialog holds would go with it. The admin could then
// believe that the save was complete. invited-section.tsx holds its cancel error the same way.
//
// Each member has its own failure: the result of one member says nothing about the roles of another.
import { createContext, use, useCallback, useMemo, useRef, useState, type ReactElement, type ReactNode } from 'react';
import type { FormAction } from '@paigasus/console-core';
import { SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { formMessage } from '../../../_components/error-copy';
import { FormError } from '../../../_components/form-error';
import { MEMBERS_COPY, consoleRuleMessage, rolesMayHaveChanged, rolesPartlyChanged } from './roles';

/** The text of a failed role save. It says when roles changed or may have changed, and why the save stopped. */
export function roleSaveErrorText(error: PaigasusError): string {
  const reason = consoleRuleMessage(error) ?? formMessage(error);
  if (rolesPartlyChanged(error)) return `${MEMBERS_COPY.partlyChanged} ${reason}`;
  return rolesMayHaveChanged(error) ? `${MEMBERS_COPY.mayHaveChanged} ${reason}` : reason;
}

type Member = { readonly principalPrn: string; readonly name: string };
type Failure = Member & { readonly dialog: object; readonly error: PaigasusError };

/** `dialog` is one object for each opening of a dialog. */
type RoleSaves = {
  /** The action, with its result kept here too. */
  readonly keep: (dialog: object, member: Member, action: FormAction) => FormAction;
  /** Says that the dialog is on the screen. Returns the function that says it is gone. */
  readonly show: (dialog: object) => () => void;
  /** The user closed the dialog, so the user read its error. */
  readonly dismiss: (dialog: object) => void;
  /** The action, which drops the failure of the member when it succeeds. For the removal of a member. */
  readonly forgetOnSuccess: (principalPrn: string, action: FormAction) => FormAction;
};

/** The failures that do not match. */
function without(failures: ReadonlyMap<string, Failure>, matches: (failure: Failure) => boolean): ReadonlyMap<string, Failure> {
  return new Map([...failures].filter(([, failure]) => !matches(failure)));
}

const RoleSavesContext = createContext<RoleSaves | null>(null);

export function useRoleSaves(): RoleSaves | null {
  return use(RoleSavesContext);
}

export function RoleSaveFailures({ children }: { readonly children: ReactNode }): ReactElement {
  // Key: `principalPrn`. A Map keeps the order of insertion, so the messages do not change places.
  const [failures, setFailures] = useState<ReadonlyMap<string, Failure>>(() => new Map());
  const [shown, setShown] = useState<ReadonlySet<object>>(() => new Set());
  const forget = useCallback((principalPrn: string) => setFailures((current) => without(current, (failure) => failure.principalPrn === principalPrn)), []);
  const saves = useMemo<RoleSaves>(
    () => ({
      // No clear before the call: the action runs in a transition, so React shows no update until the result.
      keep: (dialog, member, action) => async (previous, form) => {
        const result = await action(previous, form);
        if (result?.ok === true) forget(member.principalPrn);
        else if (result !== null) setFailures((current) => new Map(current).set(member.principalPrn, { ...member, dialog, error: result.error }));
        return result;
      },
      show: (dialog) => {
        setShown((current) => new Set(current).add(dialog));
        return () => setShown((current) => new Set([...current].filter((other) => other !== dialog)));
      },
      dismiss: (dialog) => setFailures((current) => without(current, (failure) => failure.dialog === dialog)),
      forgetOnSuccess: (principalPrn, action) => async (previous, form) => {
        const result = await action(previous, form);
        if (result?.ok === true) forget(principalPrn);
        return result;
      },
    }),
    [forget],
  );
  const wrapperRef = useRef<HTMLDivElement>(null);
  // The focused button goes away, so the focus moves first: the next button, the previous one, or the wrapper.
  const moveFocus = (button: HTMLButtonElement): void => {
    const all = [...(wrapperRef.current?.querySelectorAll<HTMLButtonElement>('button[data-dismiss]') ?? [])];
    const at = all.indexOf(button);
    (all[at + 1] ?? all[at - 1] ?? wrapperRef.current)?.focus();
  };
  return (
    <RoleSavesContext value={saves}>
      <div ref={wrapperRef} tabIndex={-1} data-testid="role-saves" className="flex flex-col gap-3">
        {/* Not while its dialog is on the screen: the dialog shows the same error. */}
        {[...failures.values()].map((failure) =>
          shown.has(failure.dialog) ? null : (
            <div key={failure.principalPrn} className="flex items-start justify-between gap-3">
              <FormError error={failure.error} message={MEMBERS_COPY.saveFailedFor(failure.name, roleSaveErrorText(failure.error))} />
              <button
                type="button"
                data-dismiss
                aria-label={MEMBERS_COPY.dismissFailureFor(failure.name)}
                className={SECONDARY_BUTTON_CLASS}
                onClick={(event) => {
                  moveFocus(event.currentTarget);
                  forget(failure.principalPrn);
                }}
              >
                {MEMBERS_COPY.dismiss}
              </button>
            </div>
          ),
        )}
        {children}
      </div>
    </RoleSavesContext>
  );
}
