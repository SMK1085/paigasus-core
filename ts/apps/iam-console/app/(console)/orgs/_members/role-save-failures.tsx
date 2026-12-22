// SPDX-License-Identifier: Apache-2.0
'use client';

// The error of a failed role save, held ABOVE the table rows (SMA-1001). The refresh after a save can
// remove the row or its actions: a role filter, a page boundary, or roles that the page cannot read. The
// dialog then unmounts, and an error that only the dialog holds would go with it. The admin could then
// believe that the save was complete. invited-section.tsx holds its cancel error the same way.
import { createContext, use, useMemo, useState, type ReactElement, type ReactNode } from 'react';
import type { FormAction } from '@paigasus/console-core';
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
};

const RoleSavesContext = createContext<RoleSaves | null>(null);

export function useRoleSaves(): RoleSaves | null {
  return use(RoleSavesContext);
}

export function RoleSaveFailures({ children }: { readonly children: ReactNode }): ReactElement {
  const [failure, setFailure] = useState<Failure | null>(null);
  const [shown, setShown] = useState<ReadonlySet<object>>(() => new Set());
  const saves = useMemo<RoleSaves>(
    () => ({
      keep: (dialog, member, action) => async (previous, form) => {
        setFailure((current) => (current?.principalPrn === member.principalPrn ? null : current));
        const result = await action(previous, form);
        if (result?.ok === true) setFailure(null);
        else if (result !== null) setFailure({ ...member, dialog, error: result.error });
        return result;
      },
      show: (dialog) => {
        setShown((current) => new Set(current).add(dialog));
        return () => setShown((current) => new Set([...current].filter((other) => other !== dialog)));
      },
      dismiss: (dialog) => setFailure((current) => (current?.dialog === dialog ? null : current)),
    }),
    [],
  );
  return (
    <RoleSavesContext value={saves}>
      {/* Not while its dialog is on the screen: the dialog shows the same error. */}
      {failure === null || shown.has(failure.dialog) ? null : <FormError error={failure.error} message={MEMBERS_COPY.saveFailedFor(failure.name, roleSaveErrorText(failure.error))} />}
      {children}
    </RoleSavesContext>
  );
}
