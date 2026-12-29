// SPDX-License-Identifier: Apache-2.0
//
// The three error boundaries: each shows fixed copy and Next's digest, never the
// error's message.
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import ConsoleError from '../../app/(console)/error';
import RootError from '../../app/error';
import GlobalError from '../../app/global-error';

const error = Object.assign(new Error('internal detail: db password rejected'), { digest: 'digest-123' });
const reset = (): void => undefined;

describe('the error boundaries', () => {
  it.each([
    ['(console)/error.tsx', () => renderToStaticMarkup(<ConsoleError error={error} reset={reset} />)],
    ['app/error.tsx', () => renderToStaticMarkup(<RootError error={error} reset={reset} />)],
    ['app/global-error.tsx', () => renderToStaticMarkup(<GlobalError error={error} />)],
  ])('%s shows the digest and hides the message', (_name, render) => {
    const html = render();
    expect(html).toContain('digest-123');
    expect(html).not.toContain('db password');
  });

  it.each([
    ['(console)/error.tsx', () => renderToStaticMarkup(<ConsoleError error={error} reset={reset} />), 'console-error'],
    ['app/error.tsx', () => renderToStaticMarkup(<RootError error={error} reset={reset} />), 'root-error'],
  ])('%s has one h1, the fixed words and a retry button', (_name, render, testId) => {
    const html = render();
    expect(html).toContain(`data-testid="${testId}"`);
    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(html).toContain('Something went wrong');
    expect(html).toContain('Try again');
  });

  it('app/error.tsx keeps the link to the start page', () => {
    expect(renderToStaticMarkup(<RootError error={error} reset={reset} />)).toContain('href="/agents/"');
  });
});
