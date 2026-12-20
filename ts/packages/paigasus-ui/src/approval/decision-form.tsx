// SPDX-License-Identifier: Apache-2.0
'use client';

// The Approve and Deny buttons (SMA-795, SMA-799). It imports only ./state (types and text). Any
// result replaces the form, so a second decision cannot be sent from this page. Both buttons are
// disabled while a submit runs. When the result replaces the form, the focus moves to the result: the
// focused button is gone, and the move makes a screen reader read the result.
//
// The caller passes the hidden inputs as `fields`, and the extra part of a failure as
// `failureTail`. A server component cannot pass a function to a client component, so a caller
// that renders this form from a server component wraps it in its own client component.
import { useActionState, type ReactElement, type ReactNode } from 'react';
import { APPROVAL_COPY, failureCopy, storedDecisionText, type DecideState } from './state';

/**
 * The hidden inputs. The name `decision` is not allowed: it belongs to the two buttons, and a
 * hidden input with that name would come first in the form data and so win over the button.
 */
export type DecisionFormFields = Readonly<Record<string, string>> & { readonly decision?: never };

export type DecisionFormProps = {
  readonly fields: DecisionFormFields;
  readonly action: (previous: DecideState, form: FormData) => Promise<DecideState>;
  readonly failureTail?: (state: Extract<DecideState, { kind: 'failure' }>) => ReactNode;
  /** Disables both buttons from outside, for example until the page has hydrated. */
  readonly disabled?: boolean;
  /**
   * The id of the element that says WHAT the buttons decide. A page with many forms has many buttons
   * named "Approve", so each button gets this description. The button keeps its name.
   */
  readonly describedBy?: string;
};

/**
 * A ref callback: the result takes the focus when it mounts, but only when the focus is lost (the button
 * that the user pressed is gone, so the focus is on the body). A user who moved to another control while
 * the request ran keeps the focus there. This matters on a page with many forms.
 */
const focusOnMount = (element: HTMLElement | null): void => {
  if (element === null) return;
  const active = document.activeElement;
  if (active === null || active === document.body) element.focus();
};

export function DecisionForm({ fields, action, failureTail, disabled = false, describedBy }: DecisionFormProps): ReactElement {
  const [state, submit, pending] = useActionState(action, null);
  const names = Object.keys(fields);
  if (names.includes('decision')) throw new Error('DecisionForm: the field name "decision" is reserved for the buttons');

  if (state === null) {
    return (
      <form action={submit} data-testid="approval-decision" className="mt-6 flex gap-3">
        {names.map((name) => (
          <input key={name} type="hidden" name={name} value={fields[name]} />
        ))}
        <button type="submit" name="decision" value="approve" disabled={pending || disabled} aria-describedby={describedBy} className="rounded border px-4 py-2 text-sm font-medium">
          Approve
        </button>
        <button type="submit" name="decision" value="deny" disabled={pending || disabled} aria-describedby={describedBy} className="rounded border px-4 py-2 text-sm font-medium">
          Deny
        </button>
      </form>
    );
  }
  if (state.kind === 'recorded') {
    return (
      <p ref={focusOnMount} tabIndex={-1} role="status" data-testid="approval-outcome">
        {state.approval.decision === 'approve' ? APPROVAL_COPY.recordedApprove : APPROVAL_COPY.recordedDeny}
      </p>
    );
  }
  if (state.kind === 'closed') {
    return (
      <p ref={focusOnMount} tabIndex={-1} role="status" data-testid="approval-outcome">
        {state.approval === null ? APPROVAL_COPY.closedNoRecord : storedDecisionText(state.approval)}
      </p>
    );
  }
  return (
    <section ref={focusOnMount} tabIndex={-1} role="alert" data-testid="approval-failure" data-failure={state.failure}>
      <p>{failureCopy(state.failure)}</p>
      {failureTail === undefined ? null : failureTail(state)}
    </section>
  );
}
