// SPDX-License-Identifier: Apache-2.0
//
// The Tools panel of a team or a project (SMA-917, SMA-1111). The panel is in @paigasus/app-shell.
// This CLIENT file gives it `renderError`, because a server page cannot pass that function. It
// imports no Server Action: the page passes the two actions.
'use client';

import type { ReactElement } from 'react';
import { ToolGrantPanel as SharedToolGrantPanel, type ToolGrantNoun, type ToolGrantPanelActions } from '@paigasus/app-shell';
import type { ToolGrantOk } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { FormError } from '../../../_components/form-error';

export function ToolGrantPanel({ view, noun, actions }: { readonly view: ToolGrantOk; readonly noun: ToolGrantNoun; readonly actions: ToolGrantPanelActions<PaigasusError> }): ReactElement {
  return <SharedToolGrantPanel view={view} noun={noun} actions={actions} renderError={(error) => <FormError error={error} />} />;
}
