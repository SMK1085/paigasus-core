// SPDX-License-Identifier: Apache-2.0

import type { ReactElement } from 'react';
import { cn } from '../lib/cn';

/*
 * Hand-written, not shadcn-generated — see the package README. One line of a long text, for a table
 * cell: it is cut with an ellipsis. The whole text stays in the page, so assistive technology reads it,
 * and the title shows it to a pointer. No state, so a server component may render it.
 */

export type TruncatedTextProps = {
  readonly text: string;
  /** Replaces the largest width, `max-w-64`. */
  readonly className?: string;
};

export function TruncatedText({ text, className }: TruncatedTextProps): ReactElement {
  return (
    <bdi title={text} className={cn('inline-block max-w-64 truncate align-bottom', className)}>
      {text}
    </bdi>
  );
}
