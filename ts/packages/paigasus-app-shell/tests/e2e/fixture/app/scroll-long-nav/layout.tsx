// SPDX-License-Identifier: Apache-2.0
import type { ReactElement, ReactNode } from 'react';
import { AppShell, navStateOf, type NavEntry } from '@paigasus/app-shell';
import type { ServiceState } from '@paigasus/discovery/types';
import '../scroll/scroll.css';

export const metadata = { title: 'Scroll fixture, long navigation' };

const IAM_UP: ServiceState = { state: 'available', service: 'iam', descriptor: { service: 'iam', version: '0.0.0', capabilities: [] }, capabilities: [] };

export default function ScrollLongNavLayout({ children }: { children: ReactNode }): ReactElement {
  const nav: NavEntry[] = Array.from({ length: 40 }, (_, index) => ({
    zone: 'iam',
    href: `/iam/scroll-long-nav/item-${String(index + 1)}`,
    label: `Entry ${String(index + 1)}`,
    state: navStateOf(IAM_UP),
  }));
  return (
    <AppShell brand={{ label: 'IAM', href: '/iam' }} nav={nav}>
      {children}
    </AppShell>
  );
}
