// SPDX-License-Identifier: Apache-2.0
'use client';

import type { ReactElement, ReactNode } from 'react';
import { cn } from '../lib/cn';

/*
 * Hand-written, not shadcn-generated — see the package README. A small status pill. The tone
 * is exposed as `data-tone` so a test or a stylesheet can read it without parsing classes.
 */

export type BadgeTone = 'neutral' | 'warning' | 'muted';

export interface BadgeProps {
  children: ReactNode;
  tone?: BadgeTone;
  className?: string;
  title?: string;
}

const TONE_CLASS: Record<BadgeTone, string> = {
  neutral: 'border-border text-foreground',
  warning: 'border-amber-600 text-amber-700 dark:border-amber-400 dark:text-amber-300',
  muted: 'border-border text-muted-foreground',
};

export function Badge({ children, tone = 'neutral', className, title }: BadgeProps): ReactElement {
  return (
    <span data-slot="badge" data-tone={tone} title={title} className={cn('inline-flex items-center border px-2 py-0.5 text-xs font-medium rounded-pgs', TONE_CLASS[tone], className)}>
      {children}
    </span>
  );
}
