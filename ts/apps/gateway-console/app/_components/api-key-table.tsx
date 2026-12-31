// SPDX-License-Identifier: Apache-2.0
//
// The table of the API keys of one service account (SMA-1138). One key is one row. The list comes
// from the server one page at a time, so no column has a sort, a filter or a group. The order is the
// order of IAM (SMA-636 spec § 5.7).
'use client';

import { ZoneLink } from '@paigasus/app-shell';
import { Button, DateTime } from '@paigasus/ui';
import { defineDataTable } from '@paigasus/ui/data-table';
import type { ReactElement } from 'react';
import { KEY_STATUS_LABEL, type ApiKeyRowView } from '../(console)/service-accounts/view';
// A type import only, so there is no import cycle at runtime.
import type { Ask } from './service-account-panel';

export type ApiKeyContext = {
  /** True when a row has the Tools link. The column shows only then. */
  readonly showTools: boolean;
  readonly toolsHref: (id: string) => string;
  readonly saPrn: string;
  /** True while an action of the section runs. */
  readonly disabled: boolean;
  /** `undefined` for a person who cannot revoke a key. */
  readonly onRevoke: ((ask: Ask, opener: HTMLButtonElement) => void) | undefined;
};

function RevokeKeyButton({
  saPrn,
  keyId,
  prefix,
  disabled,
  onAsk,
}: {
  readonly saPrn: string;
  readonly keyId: string;
  readonly prefix: string;
  readonly disabled: boolean;
  readonly onAsk: (ask: Ask, opener: HTMLButtonElement) => void;
}): ReactElement {
  return (
    <Button
      disabled={disabled}
      onClick={(event) => {
        const form = new FormData();
        form.set('saPrn', saPrn);
        form.set('keyId', keyId);
        onAsk(
          {
            testId: `revoke-key-${keyId}`,
            title: 'Revoke API key',
            description: `Revoke the key ${prefix}? A client that sends it can no longer call models.`,
            confirmLabel: 'Revoke',
            form,
          },
          event.currentTarget,
        );
      }}
    >
      Revoke
    </Button>
  );
}

export const apiKeyTable = defineDataTable<ApiKeyRowView, ApiKeyContext>({
  rowId: (row) => row.id,
  rowProps: (row) => ({ 'data-testid': 'api-key-row', 'data-status': row.status }),
  columnVisible: (id, { showTools, onRevoke }) => (id !== 'tools' || showTools) && (id !== 'revoke' || onRevoke !== undefined),
  columns: (col) => [
    col.accessor('prefix', {
      header: 'Prefix',
      rowHeader: true,
      cell: ({ row }) => (
        <>
          <code>{row.original.prefix}</code>
          {row.original.otherScope === null ? null : (
            <p data-testid="api-key-scope" className="text-muted-foreground text-xs font-normal">
              {`Scope: ${row.original.otherScope}. The gateway checks model calls against this scope.`}
            </p>
          )}
        </>
      ),
    }),
    col.accessor('status', { header: 'Status', cell: ({ row }) => KEY_STATUS_LABEL[row.original.status] }),
    col.accessor('created', { header: 'Created', cell: ({ row }) => <DateTime dateOnly value={row.original.created} fallback="" /> }),
    col.accessor('expires', { header: 'Expires', cell: ({ row }) => <DateTime dateOnly value={row.original.expires} fallback="Never" /> }),
    col.accessor('lastUsed', { header: 'Last used', cell: ({ row }) => <DateTime dateOnly value={row.original.lastUsed} fallback="Never" /> }),
    col.display({
      id: 'tools',
      header: 'Tools',
      headerHidden: true,
      cell: ({ row, context }) =>
        row.original.tools ? (
          // The ONLY link that sets `tools`. The pagers, the select links and the frame links drop it.
          <ZoneLink prefetch={false} href={context.toolsHref(row.original.id)} aria-label={`Tools of key ${row.original.prefix}`} className="hover:underline">
            Tools
          </ZoneLink>
        ) : null,
    }),
    col.display({
      id: 'revoke',
      header: 'Revoke',
      headerHidden: true,
      cell: ({ row, context }) =>
        context.onRevoke !== undefined && row.original.status === 'active' ? (
          <RevokeKeyButton saPrn={context.saPrn} keyId={row.original.id} prefix={row.original.prefix} disabled={context.disabled} onAsk={context.onRevoke} />
        ) : null,
    }),
  ],
});
