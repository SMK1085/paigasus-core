// SPDX-License-Identifier: Apache-2.0
//
// /iam/audit (spec § 6.6, AC 4). The page asks discovery, not mayI(): the Audit nav entry is the
// affordance and mayI() hides it (Task 15); a typed URL is a user action, and IAM answers it.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { notFound } from 'next/navigation';
import { ConsolePage, ZoneLink } from '@paigasus/app-shell';
import { DateTime, EmptyState, ErrorState, PageHeader, SectionCard, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import { PRESENTATION_COPY } from '../../_components/error-copy';
import { PageError } from '../../_components/page-error';
import { discovery, iamClients, sessionToken } from '../../../lib/console';
import { parseCursor } from '../../../lib/paging';
import { auditGate, loadAuditPage } from './load';

export const metadata: Metadata = { title: 'Audit' };

type Props = { searchParams: Promise<Record<string, string | string[] | undefined>> };

export default async function AuditPage({ searchParams }: Props): Promise<ReactElement> {
  const [query, token] = await Promise.all([searchParams, sessionToken()]);
  const gate = auditGate(await discovery().getServiceState('iam', token));
  if (gate === 'not-found') notFound();
  if (gate === 'degraded') {
    return (
      <ConsolePage crumbs={[{ label: 'Audit' }]} className="gap-6" data-testid="audit-degraded" header={<PageHeader title="Audit log" />}>
        {/* No card is around this view: the heading is one level below the h1 of the page. */}
        <ErrorState headingLevel={2} title={PRESENTATION_COPY.degraded.title} description={PRESENTATION_COPY.degraded.body} />
      </ConsolePage>
    );
  }

  // The cursor is checked BEFORE the clients are built: a cursor the console refuses outright never
  // becomes an IAM call (review, defect 5).
  const parsed = parseCursor(query.cursor);
  if (!parsed.ok) return <PageError error={parsed.error} />;

  const clients = await iamClients();
  const data = await loadAuditPage({ audit: clients.audit }, { cursor: parsed.cursor });
  if (!data.ok) return <PageError error={data.error} />;
  const { rows, cursor, nextCursor } = data.value;

  // No link, no footer: the card then has no empty part.
  const pages =
    cursor === '' && nextCursor === null ? undefined : (
      <nav aria-label="Audit pages" className="flex gap-4 text-sm">
        {cursor === '' ? null : (
          <ZoneLink href="/iam/audit" className="hover:underline">
            First page
          </ZoneLink>
        )}
        {nextCursor === null ? null : (
          <ZoneLink href={`/iam/audit?cursor=${encodeURIComponent(nextCursor)}`} className="hover:underline">
            Next
          </ZoneLink>
        )}
      </nav>
    );

  return (
    <ConsolePage crumbs={[{ label: 'Audit' }]} className="gap-6" header={<PageHeader title="Audit log" />}>
      <SectionCard title="Entries" footer={pages}>
        {rows.length === 0 ? (
          <EmptyState headingLevel={3} title="No audit entries" />
        ) : (
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Time</TableHead>
                <TableHead>Actor</TableHead>
                <TableHead>Action</TableHead>
                <TableHead>Resource</TableHead>
                <TableHead>Outcome</TableHead>
                <TableHead>Correlation id</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {rows.map((row) => (
                <TableRow key={row.id}>
                  <TableCell>
                    <DateTime value={row.occurredAt} />
                  </TableCell>
                  <TableCell>
                    <code className="text-xs">{row.actorPrn}</code>
                  </TableCell>
                  <TableCell>{row.action}</TableCell>
                  <TableCell>
                    <code className="text-xs">{row.resourcePrn}</code>
                  </TableCell>
                  <TableCell>{row.outcome}</TableCell>
                  <TableCell>
                    <code className="text-xs">{row.correlationId}</code>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </SectionCard>
    </ConsolePage>
  );
}
