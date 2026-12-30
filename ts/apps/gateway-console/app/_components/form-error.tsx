// SPDX-License-Identifier: Apache-2.0
//
// A Server Action failed (SMA-636 § 5.1). The markup is in @paigasus/app-shell (SMA-1111). This
// adapter reads the PaigasusError. `message` replaces the copy, for the two results whose words
// depend on the control (§ 5.3 "may already be allowed" and § 5.4 "…grant every role this account
// holds"). SMA-1019 adds `detail`, a second line inside the alert. CLIENT component. It shows the
// reason's copy when the table knows the reason, else the presentation's copy, and always the
// correlation id — never IAM's message.
'use client';

import type { ReactElement } from 'react';
import { FormErrorView } from '@paigasus/app-shell';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { formMessage } from './error-copy';

export function FormError({ error, message, detail }: { readonly error: PaigasusError | null; readonly message?: string | undefined; readonly detail?: string | undefined }): ReactElement | null {
  if (error === null) return null;
  return <FormErrorView presentation={error.presentation} message={message ?? formMessage(error)} detail={detail} correlationId={error.correlationId} />;
}
