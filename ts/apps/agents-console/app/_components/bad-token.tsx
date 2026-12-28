// SPDX-License-Identifier: Apache-2.0
//
// A page token that the host refuses: a fixed text and the link to the first page.
import type { ReactElement } from 'react';
import { EmptyState, Link } from '@paigasus/ui';

export function BadToken({ first }: { readonly first: string }): ReactElement {
  return (
    <div data-testid="bad-token">
      <EmptyState title="This page link is not valid any more." headingLevel={3} />
      <Link prefetch={false} href={first} className="text-sm hover:underline">
        First page
      </Link>
    </div>
  );
}
