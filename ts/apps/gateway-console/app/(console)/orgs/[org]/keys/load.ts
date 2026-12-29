// SPDX-License-Identifier: Apache-2.0
//
// The loader of /gateway/orgs/[org]/keys (SMA-1095), and the path that an old `?sa=` link of the
// organization page goes to. GetOrganization comes first: only for an organization that the caller
// can read does the service accounts section load. The page loads nothing more, because an error of
// the whole page loses a token that is on the screen.
import 'server-only';
import { loadServiceAccountSection, type SectionDeps } from '../../../service-accounts/load';
import type { SectionView } from '../../../service-accounts/view';
import { loadOrganizationHead, type OrganizationHead, type SettingsParams } from '../load';

export type OrganizationKeys = Exclude<OrganizationHead, { readonly kind: 'ok' }> | (Extract<OrganizationHead, { readonly kind: 'ok' }> & { readonly section: SectionView });

export type OrganizationKeysDeps = SectionDeps & { readonly tenancy: Parameters<typeof loadOrganizationHead>[0] };

export async function loadOrganizationKeys(deps: OrganizationKeysDeps, params: SettingsParams & { readonly org: string }): Promise<OrganizationKeys> {
  const head = await loadOrganizationHead(deps.tenancy, params.org);
  if (head.kind !== 'ok') return head;
  const section = await loadServiceAccountSection(deps, {
    ownerPrn: head.orgPrn,
    lifecycle: head.organization.lifecycle,
    saOffset: params.saOffset,
    keyOffset: params.keyOffset,
    sa: params.sa,
    tools: params.tools,
  });
  return { ...head, section };
}

/** The keys path for an old `?sa=` link, relative to the base path. It keeps every query value. */
export function keysRedirectPath(orgId: string, query: Readonly<Record<string, string | string[] | undefined>>): string {
  const search = new URLSearchParams();
  for (const [name, value] of Object.entries(query)) {
    if (value === undefined) continue;
    for (const item of typeof value === 'string' ? [value] : value) search.append(name, item);
  }
  return `/orgs/${orgId}/keys?${search.toString()}`;
}
