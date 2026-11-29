// SPDX-License-Identifier: Apache-2.0
import type { ReactElement, ReactNode } from 'react';
import { AppShell, navStateOf, type NavEntry } from '@paigasus/app-shell';
import type { ServiceState } from '@paigasus/discovery/types';
import './scroll.css';

export const metadata = { title: 'Scroll fixture' };

const IAM_UP: ServiceState = { state: 'available', service: 'iam', descriptor: { service: 'iam', version: '0.0.0', capabilities: [] }, capabilities: [] };

// AppShell is mounted ONCE here, as the consoles mount it, so a navigation between the two pages
// does not remount it.
export default function ScrollLayout({ children }: { children: ReactNode }): ReactElement {
  const nav: NavEntry[] = [
    { zone: 'iam', href: '/iam/scroll/a', label: 'Page A', state: navStateOf(IAM_UP) },
    { zone: 'iam', href: '/iam/scroll/b', label: 'Page B', state: navStateOf(IAM_UP) },
  ];
  return (
    <AppShell brand={{ label: 'IAM', href: '/iam' }} nav={nav}>
      {children}
    </AppShell>
  );
}
