// SPDX-License-Identifier: Apache-2.0
//
// /iam/users/[user] (SMA-1118, design section 5): one user, read-only. IAM decides at each call who can
// read it. A typed URL is a user action, so the page needs no capability and asks no mayI(). Only the
// Roles card depends on `iam.authz.cedar`.
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { notFound } from 'next/navigation';
import { ConsolePage } from '@paigasus/app-shell';
import { isUuid } from '@paigasus/console-core';
import { Badge, PageHeader } from '@paigasus/ui';
import { PageError } from '../../../_components/page-error';
import { discovery, iamClients, sessionToken } from '../../../../lib/console';
import { personName } from '../../../../lib/person-name';
import { loadUserPage } from './load';
import { IdentitiesSection, MembershipsSection, ProfileSection, RolesSection, statusText } from './user-sections';

export const metadata: Metadata = { title: 'User' };

type Props = { params: Promise<{ user: string }> };

export default async function UserPage({ params }: Props): Promise<ReactElement> {
  const { user: segment } = await params;
  // Before the clients are built: a segment that is not a UUID never becomes an IAM call.
  if (!isUuid(segment)) notFound();
  const [clients, token] = await Promise.all([iamClients(), sessionToken()]);
  const iam = await discovery().getServiceState('iam', token);
  const loaded = await loadUserPage({ users: clients.users, authz: clients.authz, tenancy: clients.tenancy, iam }, segment);
  if (!loaded.ok) return <PageError error={loaded.error} />;
  if (loaded.value === null) notFound();
  const { user, identities, grants, memberships, orgNames } = loaded.value;
  const name = personName(user, user.prn);
  const badge = <Badge tone={user.status === 'disabled' ? 'warning' : 'neutral'}>{statusText(user.status)}</Badge>;

  return (
    <ConsolePage
      crumbs={[{ label: 'Users', href: '/iam/users' }, { label: name }]}
      className="gap-6"
      // With no visible display name the title is the email, so the meta line does not repeat it.
      header={<PageHeader title={name} badge={badge} {...(user.displayName.trim() === '' || user.email === '' ? {} : { meta: user.email })} />}
    >
      <ProfileSection user={user} identities={identities} />
      <IdentitiesSection identities={identities} />
      <RolesSection grants={grants} orgNames={orgNames} />
      <MembershipsSection memberships={memberships} orgNames={orgNames} />
    </ConsolePage>
  );
}
