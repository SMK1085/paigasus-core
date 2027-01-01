// SPDX-License-Identifier: Apache-2.0
//
// The header of the organization, team and project pages (SMA-636 spec § 4.1; controller F6:
// ONE copy, so the pages cannot drift in shape; controller F17a: the status badge shows for
// every lifecycle, "Active" included, so it always names the node's own status, not only an
// exceptional one). It is the shared PageHeader (SMA-1095) with the node's data: the slug and the
// `extra` lines are the muted text below the name, and "Manage in IAM" is the action.
import type { ReactElement, ReactNode } from 'react';
import { ZoneLink } from '@paigasus/app-shell';
import { PageHeader } from '@paigasus/ui';

/** The status badge of a node's page header. */
export function NodeStatusBadge({ status }: { readonly status: string }): ReactElement {
  return (
    <span data-testid="node-status" className="border-input text-muted-foreground rounded-pgs border px-2 py-0.5 text-xs font-medium">
      {status}
    </span>
  );
}

/** The "Manage in IAM" action of a page header. null: the zone map has no page for it. */
export function manageInIam(manage: string | null): ReactElement | null {
  return manage === null ? null : (
    <ZoneLink href={manage} data-testid="manage-in-iam" className="text-sm underline">
      Manage in IAM
    </ZoneLink>
  );
}

export type NodeHeaderProps = {
  readonly name: string;
  readonly status: string;
  readonly slug: string;
  /** More lines of muted text, for example "Team: X" or the gateway state line. */
  readonly extra?: ReactNode;
  readonly manage: string | null;
  /** The list of the single requests of the node (SMA-1163). The tab "Usage" gives it. */
  readonly logs?: string | null;
};

export function NodeHeader({ name, status, slug, extra, manage, logs = null }: NodeHeaderProps): ReactElement {
  return (
    <PageHeader
      title={name}
      badge={<NodeStatusBadge status={status} />}
      meta={
        <>
          <p>{slug}</p>
          {extra}
        </>
      }
      actions={
        logs === null ? (
          manageInIam(manage)
        ) : (
          <>
            {/* No prefetch: the list costs two calls. */}
            <ZoneLink href={logs} prefetch={false} data-testid="node-logs" className="text-sm underline">
              Logs
            </ZoneLink>
            {manageInIam(manage)}
          </>
        )
      }
    />
  );
}
