// SPDX-License-Identifier: Apache-2.0
import type { ReactElement } from 'react';

export default function ScrollLongNavPage(): ReactElement {
  return (
    <div>
      <h1>Long navigation</h1>
      {Array.from({ length: 60 }, (_, index) => (
        <p key={index} style={{ height: 50, margin: 0 }}>
          Paragraph {index + 1}
        </p>
      ))}
    </div>
  );
}
