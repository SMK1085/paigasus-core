// SPDX-License-Identifier: Apache-2.0
'use client';

import type { ReactElement } from 'react';
import type { FormAction } from '@paigasus/console-core';
import { CreateDialog } from '../../_components/create-dialog';

/** The "Add organization" button and its dialog. */
export function CreateOrganizationDialog({ action }: { readonly action: FormAction }): ReactElement {
  return <CreateDialog label="Add organization" testId="create-organization" formTitle="Create organization" createdMessage="Organization created." action={action} />;
}
