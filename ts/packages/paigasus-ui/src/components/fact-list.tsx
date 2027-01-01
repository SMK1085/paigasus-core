// SPDX-License-Identifier: Apache-2.0

import type { ReactElement, ReactNode } from 'react';

/*
 * Hand-written, not shadcn-generated — see the package README. The fields of one object: a
 * description list with the label at the left. In a narrow window the value goes below its label.
 * No state, so a server component may render it.
 */

export function FactList({ children }: { readonly children: ReactNode }): ReactElement {
  return <dl className="grid grid-cols-1 gap-x-6 text-sm sm:grid-cols-[max-content_1fr] sm:gap-y-2">{children}</dl>;
}

/** One field. It is a child of `FactList` only. */
export function FactItem({ label, children }: { readonly label: string; readonly children: ReactNode }): ReactElement {
  return (
    <>
      <dt className="text-muted-foreground">{label}</dt>
      <dd className="min-w-0 wrap-anywhere max-sm:mb-2">{children}</dd>
    </>
  );
}
