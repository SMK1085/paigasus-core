// SPDX-License-Identifier: Apache-2.0
import type { ReactElement } from 'react';
import { ZoneLink } from '@paigasus/app-shell';

export default function PageB(): ReactElement {
  return (
    <div>
      <h1>Page B</h1>
      <p>
        <ZoneLink href="/iam/scroll/a">
          Go to page A
        </ZoneLink>
      </p>
      {Array.from({ length: 60 }, (_, index) => (
        <p key={index} id={index === 30 ? 'target' : undefined} style={{ height: 50, margin: 0 }}>
          Paragraph {index + 1} of page B
        </p>
      ))}
    </div>
  );
}
