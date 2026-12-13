// SPDX-License-Identifier: Apache-2.0
//
// The overview rows of a node page (SMA-931 spec § 7.1). A SERVER component. A hidden row is not rendered.
import type { ReactElement } from 'react';
import { SettingsList, SettingsListItem } from '@paigasus/ui';
import { PAGE_SIZE } from '../../../lib/paging';
import type { OverviewData } from './[org]/load';

/** "1 team", "2 teams", "50+ teams" when the first page is full. */
export function childCountLabel(count: number, noun: 'team' | 'project'): string {
  if (count >= PAGE_SIZE) return `${count}+ ${noun}s`;
  return count === 1 ? `1 ${noun}` : `${count} ${noun}s`;
}

const countMeta = (count: string | null): ReactElement | undefined => (count === null ? undefined : <span className="text-muted-foreground text-sm">{count}</span>);

export function OverviewRows({
  label,
  base,
  data,
  children,
}: {
  readonly label: string;
  readonly base: string;
  readonly data: OverviewData;
  readonly children: { readonly title: 'Teams' | 'Projects'; readonly description: string } | null;
}): ReactElement {
  return (
    <SettingsList label={label}>
      {data.general ? <SettingsListItem href={`${base}/general`} title="General" description="Name, slug, archive" /> : null}
      {data.members.shown ? <SettingsListItem href={`${base}/members`} title="Members" description="Manage members and roles" meta={countMeta(data.members.count)} /> : null}
      {children === null ? null : <SettingsListItem href={`${base}/${children.title.toLowerCase()}`} title={children.title} description={children.description} meta={countMeta(data.children.count)} />}
    </SettingsList>
  );
}
