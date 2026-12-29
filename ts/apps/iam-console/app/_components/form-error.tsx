// SPDX-License-Identifier: Apache-2.0
//
// A Server Action failed (spec § 6.1, third column). CLIENT component: a form renders it from its
// useActionState result, and a frame from its runner result. It shows the reason's copy when the
// form knows the reason, else the presentation's copy, and always the correlation id — never IAM's
// message. `message` replaces the copy when it is set (SMA-629 spec § 6.5), as in the gateway
// console's copy of this file.
'use client';

import type { ReactElement } from 'react';
import { FormErrorView } from '@paigasus/app-shell';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { formMessage } from './error-copy';

export function FormError({ error, message }: { readonly error: PaigasusError | null; readonly message?: string | undefined }): ReactElement | null {
  if (error === null) return null;
  return <FormErrorView presentation={error.presentation} message={message ?? formMessage(error)} correlationId={error.correlationId} />;
}
