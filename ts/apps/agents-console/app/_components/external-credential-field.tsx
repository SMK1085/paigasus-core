// SPDX-License-Identifier: Apache-2.0
//
// The field for the credential of an external agent (SMA-1045). The field is uncontrolled: the value stays
// in the DOM until a submit takes it (takeCredential), so no React state holds it. It has no `name` and no
// value, so no form post and no server markup can hold it. The caller mounts it only after hydration.
import type { ReactElement } from 'react';
import { Field, Input } from '@paigasus/ui';
import { EXTERNAL_FIELD_IDS } from './external-agent-submit';
import { EXTERNAL_CREDENTIAL_COPY } from './external-copy';

/** The mounted input, or null. */
export const credentialField = (): HTMLInputElement | null => document.querySelector<HTMLInputElement>(`#${EXTERNAL_FIELD_IDS.credential}`);

export type ExternalCredentialFieldProps = {
  readonly label: string;
  readonly required: boolean;
  /** A submit runs. The field stays focusable. */
  readonly busy: boolean;
  /** The URL of the agent starts with http://. */
  readonly plainHttp: boolean;
  readonly error?: string;
  /** The last submit took the value, and the user must enter it again. It is a request, not an error. */
  readonly enterAgain?: boolean;
  /** The user typed. It gets no value. */
  readonly onInput?: () => void;
};

export function ExternalCredentialField({ label, required, busy, plainHttp, error, enterAgain = false, onInput }: ExternalCredentialFieldProps): ReactElement {
  return (
    <Field
      label={label}
      htmlFor={EXTERNAL_FIELD_IDS.credential}
      description={
        <>
          {/* The space separates the texts in the accessible description. */}
          {EXTERNAL_CREDENTIAL_COPY.hint} {/* The colours of the warning tone of Badge. */}
          {plainHttp ? <span className="mt-1.5 block text-amber-700 dark:text-amber-300">{EXTERNAL_CREDENTIAL_COPY.plainHttp}</span> : null}{' '}
          {enterAgain ? <span className="text-foreground mt-1.5 block">{EXTERNAL_CREDENTIAL_COPY.enterAgain}</span> : null}
        </>
      }
      {...(error === undefined ? {} : { error })}
    >
      <Input
        type="password"
        // A browser ignores "off" on a password field. A saved password must not go to an agent unseen.
        autoComplete="new-password"
        data-1p-ignore="true"
        data-lpignore="true"
        data-bwignore="true"
        spellCheck={false}
        readOnly={busy}
        {...(required ? { 'aria-required': true } : {})}
        onInput={() => {
          onInput?.();
        }}
      />
    </Field>
  );
}
