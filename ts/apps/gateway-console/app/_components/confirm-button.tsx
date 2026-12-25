// SPDX-License-Identifier: Apache-2.0
//
// A two-step confirm control (SMA-636 spec § 4.6, § 5.5, § 5.6). COPY of iam-console's
// ArchiveButton (app/_components/lifecycle-button.tsx), recorded in spec § 9; nothing gates a
// divergence. Three changes: it takes its words and its hidden fields as props, it hands the
// submitted form to `onConfirm` instead of posting it, because the section runs every action in
// its own transition and shows every result in ONE result region (§ 4.6), so it has no error area,
// and it moves the focus (SMA-1019): to "Cancel" when it asks, and back to the first button after
// "Cancel". After the confirm, the caller decides where the focus goes.
//
// The question has an id, and the form and both buttons point at it: the focus goes to a button, and a
// screen reader then says which object the step is about.
//
// The first state has NO form, so with JavaScript off the action is not possible at all.
'use client';

import { useEffect, useId, useRef, useState, type ReactElement } from 'react';
import { PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from '@paigasus/ui';

export type ConfirmButtonProps = {
  readonly testId: string;
  readonly label: string;
  readonly confirmLabel: string;
  readonly confirmation: string;
  readonly hidden: Readonly<Record<string, string>>;
  readonly disabled: boolean;
  /** The accessible name of the first button, where the label alone does not say the object. */
  readonly accessibleName?: string;
  readonly onConfirm: (form: FormData) => void;
};

export function ConfirmButton({ testId, label, confirmLabel, confirmation, hidden, disabled, accessibleName, onConfirm }: ConfirmButtonProps): ReactElement {
  const [confirming, setConfirming] = useState(false);
  const questionId = useId();
  const openRef = useRef<HTMLButtonElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  /** The button that takes the focus after the next render. */
  const focusRef = useRef<'open' | 'cancel' | null>(null);
  useEffect(() => {
    const to = focusRef.current;
    focusRef.current = null;
    if (to !== null) (to === 'open' ? openRef : cancelRef).current?.focus();
  });
  return (
    <div data-testid={testId} className="flex flex-col gap-2">
      {confirming ? (
        <form
          aria-label={confirmLabel}
          aria-describedby={questionId}
          className="flex flex-col gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            onConfirm(new FormData(event.currentTarget));
            setConfirming(false);
          }}
        >
          <p id={questionId} className="text-sm wrap-anywhere">
            {confirmation}
          </p>
          {Object.entries(hidden).map(([name, value]) => (
            <input key={name} type="hidden" name={name} value={value} />
          ))}
          <div className="flex flex-wrap gap-2">
            <button type="submit" aria-describedby={questionId} disabled={disabled} className={PRIMARY_BUTTON_CLASS}>
              {confirmLabel}
            </button>
            <button
              ref={cancelRef}
              type="button"
              aria-describedby={questionId}
              disabled={disabled}
              className={SECONDARY_BUTTON_CLASS}
              onClick={() => {
                focusRef.current = 'open';
                setConfirming(false);
              }}
            >
              Cancel
            </button>
          </div>
        </form>
      ) : (
        <button
          ref={openRef}
          type="button"
          disabled={disabled}
          aria-label={accessibleName}
          className={SECONDARY_BUTTON_CLASS}
          onClick={() => {
            focusRef.current = 'cancel';
            setConfirming(true);
          }}
        >
          {label}
        </button>
      )}
    </div>
  );
}
