// SPDX-License-Identifier: Apache-2.0
//
// The field for the credential of an external agent (SMA-1045). The field is uncontrolled: the value stays
// in the DOM until a submit takes it (takeCredential), so no React state holds it. It has no `name` and no
// value, so no form post and no server markup can hold it. The caller mounts it only after hydration.
import type { ReactElement } from 'react';
import { Field, Input } from '@paigasus/ui';
import { EXTERNAL_FIELD_IDS } from './external-agent-submit';
import { EXTERNAL_CREDENTIAL_COPY } from './external-copy';

export type ExternalCredentialFieldProps = {
  readonly label: string;
  readonly required: boolean;
  /** A submit runs. The field stays focusable. */
  readonly busy: boolean;
  /** The URL of the agent starts with http://. */
  readonly plainHttp: boolean;
  readonly error?: string;
  /** The user typed. It gets no value. */
  readonly onInput?: () => void;
};

export function ExternalCredentialField({ label, required, busy, plainHttp, error, onInput }: ExternalCredentialFieldProps): ReactElement {
  const { hint, plainHttp: httpText } = EXTERNAL_CREDENTIAL_COPY;
  return (
    <Field label={label} htmlFor={EXTERNAL_FIELD_IDS.credential} description={plainHttp ? `${hint} ${httpText}` : hint} {...(error === undefined ? {} : { error })}>
      <Input
        type="password"
        autoComplete="off"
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
