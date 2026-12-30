// SPDX-License-Identifier: Apache-2.0
'use client';

// The "Remove member" confirm dialog of the members table (SMA-1112). There is ONE dialog, above the
// rows: a removed row takes its own dialog with it, and the focus would go to the body. The row is in
// state, and it stays there while the dialog closes, so the text does not change.
import { createContext, use, useRef, useState, useTransition, type ReactElement, type ReactNode } from 'react';
import { Badge, ConfirmDialog, useToast } from '@paigasus/ui';
import type { FormAction } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { focusCardHeading } from '../../../_components/focus-card-heading';
import { FormError } from '../../../_components/form-error';
import { unknownResultMessage, unreachedError } from '../../../_components/unreached';
import type { MemberRowView } from './load';
import { useRoleSaves } from './role-save-failures';
import { MEMBERS_COPY, consoleRuleMessage, displayName, roleLabel, type NodeLevel } from './roles';

type Node = { readonly prn: string; readonly name: string; readonly level: NodeLevel };

/** Opens the dialog for a row. `opener` gets the focus back when the user cancels. */
type AskRemove = (row: MemberRowView, opener: HTMLElement | null) => void;

const RemoveMemberContext = createContext<AskRemove | null>(null);

export function useRemoveMember(): AskRemove {
  const ask = use(RemoveMemberContext);
  if (ask === null) throw new Error('A member row must render inside RemoveMemberDialog.');
  return ask;
}

export function RemoveMemberDialog({ node, remove, children }: { readonly node: Node; readonly remove: FormAction; readonly children: ReactNode }): ReactElement {
  const toast = useToast();
  const saves = useRoleSaves();
  const [target, setTarget] = useState<{ readonly open: boolean; readonly row: MemberRowView | null }>({ open: false, row: null });
  const [error, setError] = useState<PaigasusError | null>(null);
  const [pending, startWork] = useTransition();
  const openerRef = useRef<HTMLElement | null>(null);
  const removedRef = useRef(false);
  const anchorRef = useRef<HTMLDivElement>(null);
  const row = target.row;
  const close = (): void => setTarget((current) => ({ ...current, open: false }));

  const ask: AskRemove = (next, opener) => {
    openerRef.current = opener;
    removedRef.current = false;
    setError(null);
    setTarget({ open: true, row: next });
  };

  function confirm(member: MemberRowView): void {
    setError(null);
    const form = new FormData();
    form.set('principalPrn', member.principalPrn);
    form.set('nodePrn', node.prn);
    form.set('membershipId', member.membershipId ?? '');
    const action = saves === null ? remove : saves.forgetOnSuccess(member.principalPrn, remove);
    // A state update after an `await` is not part of the transition. The second `startWork` makes the
    // refusal show in the commit that ends the pending state, so the dialog controls are enabled then.
    startWork(async () => {
      try {
        const state = await action(null, form);
        if (state?.ok === true) {
          removedRef.current = true;
          toast('Member removed.');
          close();
        } else if (state !== null) startWork(() => setError(state.error));
      } catch {
        startWork(() => setError(unreachedError()));
      }
    });
  }

  return (
    <RemoveMemberContext value={ask}>
      <div ref={anchorRef} className="contents">
        {children}
      </div>
      {row === null ? null : (
        <ConfirmDialog
          open={target.open}
          onOpenChange={(next) => (next ? undefined : close())}
          title="Remove member"
          description={MEMBERS_COPY.removeConfirm(displayName(row), node.name, node.level)}
          confirmLabel="Remove"
          pending={pending}
          error={<FormError error={error} message={error === null ? undefined : (unknownResultMessage(error) ?? consoleRuleMessage(error))} />}
          onConfirm={() => confirm(row)}
          onCloseAutoFocus={(event) => {
            event.preventDefault();
            const opener = openerRef.current;
            // After a success the row goes away, now or with the refreshed page.
            if (!removedRef.current && opener?.isConnected === true) opener.focus();
            else focusCardHeading(anchorRef.current);
          }}
        >
          {row.grants.length > 0 ? (
            <ul className="flex flex-wrap gap-1" aria-label="Roles that this removes">
              {row.grants.map((grant) => (
                <li key={grant.id}>
                  <Badge>{roleLabel(grant.roleKey)}</Badge>
                </li>
              ))}
            </ul>
          ) : null}
          {row.actions.ownRow ? <p className="text-sm">{MEMBERS_COPY.ownRow(node.level)}</p> : null}
        </ConfirmDialog>
      )}
    </RemoveMemberContext>
  );
}
