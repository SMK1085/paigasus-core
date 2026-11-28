// SPDX-License-Identifier: Apache-2.0
import type { ReactElement } from 'react';
import { ZoneLink } from '@paigasus/app-shell';

export default function PageA(): ReactElement {
  return (
    <div>
      <h1>Page A</h1>
      <p>
        <ZoneLink href="/iam/scroll/b">
          Go to page B
        </ZoneLink>
      </p>
      <p>
        <ZoneLink href="/iam/scroll/b#target">
          Go to the target on page B
        </ZoneLink>
      </p>
      {Array.from({ length: 60 }, (_, index) => (
        <p key={index} style={{ height: 50, margin: 0 }}>
          Paragraph {index + 1} of page A
        </p>
      ))}
    </div>
  );
}
