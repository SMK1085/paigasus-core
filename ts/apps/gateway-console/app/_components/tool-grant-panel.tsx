// SPDX-License-Identifier: Apache-2.0
//
// The Tools panel of one API key (SMA-917). The panel is in @paigasus/app-shell (SMA-1111). This
// client file passes `renderError`, because a server page cannot pass a function. It imports no
// Server Action: the server page passes the actions.
'use client';

import type { ReactElement } from 'react';
import { ToolGrantPanel as SharedToolGrantPanel, type ToolGrantPanelActions } from '@paigasus/app-shell';
import type { ToolGrantOk } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { FormError } from './form-error';

export type ToolGrantActions = ToolGrantPanelActions<PaigasusError>;

export function ToolGrantPanel({ view, keyPrefix, actions }: { readonly view: ToolGrantOk; readonly keyPrefix: string; readonly actions: ToolGrantActions }): ReactElement {
  return <SharedToolGrantPanel view={view} noun="key" heading={`Tools of key ${keyPrefix}`} actions={actions} renderError={(error) => <FormError error={error} />} />;
}
