// SPDX-License-Identifier: Apache-2.0
//
// /iam/policies/detail?id=… (SMA-1119). One Cedar policy, read-only. The id is in the query, because
// IAM puts no limit on its characters. IAM has no GetPolicy, so the page reads the list. The id, the
// description and the text come from other people: they show as text, with a mark for each character
// that hides text. IAM sends no date and no author.
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { notFound } from 'next/navigation';
import { ConsolePage, ZoneLink } from '@paigasus/app-shell';
import { Badge, PageHeader, SectionCard } from '@paigasus/ui';
import { PageError } from '../../../_components/page-error';
import { discovery, iamClients, sessionToken } from '../../../../lib/console';
import { AccessDegraded } from '../../_access/degraded';
import { accessGate, readPolicies, type PolicyDoc } from '../../_access/load';
import { roleLabel } from '../../orgs/_members/roles';
import { isKnownRole } from '../../roles/role-catalog';
import { MarkedText } from '../marked-text';
import { isKnownPolicy, kindLabel, visibleId } from '../model';
import { UnknownBadge } from '../unknown-badge';

export const metadata: Metadata = { title: 'Policy' };

type Props = { searchParams: Promise<{ id?: string | string[] }> };

const LIST_CRUMB = { label: 'Policies', href: '/iam/policies' };

/** For an id that is not in a cut policy list (readPolicies stops at 1000 rows). The policy can exist. */
function NotFoundInCutList(): ReactElement {
  return (
    <ConsolePage crumbs={[LIST_CRUMB, { label: 'Policy' }]} className="gap-6" header={<PageHeader title="Policy" />}>
      <p className="text-muted-foreground text-sm">IAM has more than 1000 policies. This page cannot find the policy.</p>
    </ConsolePage>
  );
}

function DetailsCard({ policy }: { readonly policy: PolicyDoc }): ReactElement {
  // Only a system policy is the template of a role. A custom policy can have the id of a role.
  const roleKey = policy.system && isKnownRole(policy.id) ? policy.id : null;
  return (
    <SectionCard title="Details">
      <div className="flex flex-col gap-3 text-sm">
        <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1">
          <dt className="text-muted-foreground">Kind</dt>
          <dd>{kindLabel(policy.kind)}</dd>
          <dt className="text-muted-foreground">Description</dt>
          <dd className="min-w-0 break-words">{policy.description === '' ? '—' : <MarkedText text={policy.description} />}</dd>
        </dl>
        {roleKey === null ? null : (
          <p>
            <ZoneLink href={`/iam/roles/${encodeURIComponent(roleKey)}`} prefetch={false} className="underline">
              Role: {roleLabel(roleKey)}
            </ZoneLink>
          </p>
        )}
      </div>
    </SectionCard>
  );
}

function PolicyBadges({ policy }: { readonly policy: PolicyDoc }): ReactElement {
  return (
    <span className="flex flex-wrap items-center gap-2">
      <Badge tone="muted">{policy.system ? 'System' : 'Custom'}</Badge>
      {isKnownPolicy(policy) ? null : <UnknownBadge />}
    </span>
  );
}

export default async function PolicyPage({ searchParams }: Props): Promise<ReactElement> {
  const [{ id }, token] = await Promise.all([searchParams, sessionToken()]);
  // No id or two ids name no policy, so the page makes no IAM call. IAM accepts an empty id.
  if (typeof id !== 'string') notFound();
  const gate = accessGate(await discovery().getServiceState('iam', token));
  if (gate === 'not-found') notFound();
  // No IAM call shows that the policy exists, so the view shows no text of the URL.
  if (gate === 'degraded') return <AccessDegraded title="Policy" crumbs={[LIST_CRUMB, { label: 'Policy' }]} testId="policy-degraded" />;

  const clients = await iamClients();
  const data = await readPolicies({ authz: clients.authz });
  if (!data.ok) return <PageError error={data.error} />;
  const policy = data.value.policies.find((candidate) => candidate.id === id);
  if (policy === undefined) {
    if (data.value.truncated) return <NotFoundInCutList />;
    notFound();
  }

  // A title and a breadcrumb take text only.
  const name = visibleId(id);
  // The breadcrumb component collapses two spaces to one. A no-break space keeps them.
  const crumbs = [LIST_CRUMB, { label: name.replaceAll('  ', ' \u00a0') }];
  // PageHeader takes a string and sets dir="auto" on the h1. An id reads left to right, as in the table.
  const titleClass = '[&_h1]:whitespace-pre-wrap [&_h1]:[direction:ltr] [&_h1]:[unicode-bidi:isolate]';
  const header = <PageHeader title={name} badge={<PolicyBadges policy={policy} />} className={titleClass} />;

  return (
    <ConsolePage crumbs={crumbs} className="gap-6" header={header}>
      <DetailsCard policy={policy} />
      <SectionCard title="Policy text">
        {/* A long policy line scrolls sideways. A keyboard user needs the focus to scroll it. */}
        {/* eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex */}
        <pre tabIndex={0} role="region" aria-label="Text of the policy" dir="ltr" className="overflow-x-auto rounded border p-3 text-xs">
          <MarkedText text={policy.source} />
        </pre>
      </SectionCard>
    </ConsolePage>
  );
}
