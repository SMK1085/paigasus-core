// SPDX-License-Identifier: Apache-2.0
'use client';

import type { ReactElement, ReactNode } from 'react';
import { useLinkComponent } from '../nav/link';

/*
 * Hand-written, not shadcn-generated — see the package README. A Linear-style list of
 * navigation rows. Each row is ONE link over the whole row, rendered through the package's
 * link contract so the package imports nothing from next/*.
 */

export interface SettingsListProps {
  label: string;
  children: ReactNode;
}

export interface SettingsListItemProps {
  href: string;
  title: string;
  description: string;
  icon?: ReactNode;
  meta?: ReactNode;
}

export function SettingsList({ label, children }: SettingsListProps): ReactElement {
  return (
    <ul aria-label={label} className="border-border divide-border divide-y border rounded-pgs">
      {children}
    </ul>
  );
}

export function SettingsListItem({ href, title, description, icon, meta }: SettingsListItemProps): ReactElement {
  const LinkComponent = useLinkComponent();
  return (
    <li>
      <LinkComponent href={href} className="hover:bg-muted flex items-center gap-3 px-4 py-3">
        {icon === undefined ? null : (
          <span aria-hidden="true" className="text-muted-foreground flex size-5 shrink-0 items-center justify-center">
            {icon}
          </span>
        )}
        <span className="flex min-w-0 flex-1 flex-col">
          <span className="text-foreground text-sm font-medium">{title}</span>
          <span className="text-muted-foreground text-sm">{description}</span>
        </span>
        {meta === undefined ? null : <span className="text-muted-foreground shrink-0 text-sm">{meta}</span>}
        <svg
          aria-hidden="true"
          viewBox="0 0 16 16"
          width="16"
          height="16"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.5"
          strokeLinecap="round"
          strokeLinejoin="round"
          className="text-muted-foreground shrink-0"
        >
          <path d="M6 3l5 5-5 5" />
        </svg>
      </LinkComponent>
    </li>
  );
}
