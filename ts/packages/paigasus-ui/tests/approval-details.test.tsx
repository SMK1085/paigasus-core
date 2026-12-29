// SPDX-License-Identifier: Apache-2.0
//
// The approval details (SMA-795, SMA-799): the expiry value, the heading level and the arguments.
// The arguments are written by an agent, so they must show as literal text and never as HTML.
import { cleanup, render, screen } from '@testing-library/react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it } from 'vitest';
import { APPROVAL_COPY, ApprovalDetails, type ApprovalView } from '../src/index';

const VIEW: ApprovalView = {
  agentName: 'mailer',
  tool: 'send_email',
  prompt: 'Send?',
  displayArgs: '{}',
  displayArgsTruncated: false,
  argsHash: 'h',
  expiresAt: '2026-12-18T10:00:00Z',
  state: 'open',
  decision: null,
  decidedAt: null,
};

afterEach(() => {
  cleanup();
});

describe('ApprovalDetails expiry', () => {
  it('shows the time in the one date format, in a <time> element', () => {
    render(<ApprovalDetails approval={VIEW} />);
    const expires = screen.getByTestId('approval-expires');
    expect(expires).toHaveTextContent('18 Dec 2026, 10:00 UTC');
    expect(expires.querySelector('time')?.getAttribute('datetime')).toBe('2026-12-18T10:00:00Z');
  });

  it('shows the fixed unknown text when the time cannot be read', () => {
    expect(APPROVAL_COPY.expiresUnknown).toBe('Unknown');
    expect(renderToStaticMarkup(<ApprovalDetails approval={{ ...VIEW, expiresAt: '' }} />)).toContain('data-testid="approval-expires">Unknown<');
  });
});

describe('ApprovalDetails heading', () => {
  it('uses level 1 by default', () => {
    expect(renderToStaticMarkup(<ApprovalDetails approval={VIEW} />)).toContain('<h1 class="text-lg font-semibold">Approval request</h1>');
  });

  it.each([1, 2, 3] as const)('uses level %s when asked', (level) => {
    const html = renderToStaticMarkup(<ApprovalDetails approval={VIEW} headingLevel={level} />);
    expect(html).toContain(`<h${level} class="text-lg font-semibold">Approval request</h${level}>`);
    for (const other of [1, 2, 3].filter((n) => n !== level)) expect(html).not.toContain(`<h${other}`);
  });
});

describe('ApprovalDetails arguments', () => {
  const HOSTILE = '<img src=x onerror="alert(1)"><a href="https://evil.example">click</a> <script>boom()</script>';

  it('shows HTML in the arguments as literal text in a <pre>', () => {
    const html = renderToStaticMarkup(<ApprovalDetails approval={{ ...VIEW, displayArgs: HOSTILE }} />);
    const pre = /<pre[^>]*data-testid="approval-args"[^>]*>([\s\S]*?)<\/pre>/.exec(html)?.[1] ?? '';
    expect(pre).toBe('&lt;img src=x onerror=&quot;alert(1)&quot;&gt;&lt;a href=&quot;https://evil.example&quot;&gt;click&lt;/a&gt; &lt;script&gt;boom()&lt;/script&gt;');
    expect(html).not.toContain('<img');
    expect(html).not.toContain('<script');
    expect(html).not.toContain('<a ');
  });

  it('shows HTML in the prompt and the tool as literal text too', () => {
    const html = renderToStaticMarkup(<ApprovalDetails approval={{ ...VIEW, prompt: '<b>x</b>', tool: '<i>y</i>' }} />);
    expect(html).not.toContain('<b>');
    expect(html).not.toContain('<i>');
  });

  it('shows the cut note only when the arguments are cut', () => {
    expect(renderToStaticMarkup(<ApprovalDetails approval={VIEW} />)).not.toContain('approval-args-cut');
    expect(renderToStaticMarkup(<ApprovalDetails approval={{ ...VIEW, displayArgsTruncated: true }} />)).toContain(APPROVAL_COPY.argsCut);
  });
});

describe('ApprovalDetails agent text layout', () => {
  const html = renderToStaticMarkup(<ApprovalDetails approval={{ ...VIEW, agentName: 'a\u202Eb', tool: 'x'.repeat(200), prompt: 'line one\nline two' }} />);
  const tag = (id: string): string => new RegExp(`<(?:dd|pre)[^>]*data-testid="${id}"[^>]*>`).exec(html)?.[0] ?? '';

  it('keeps the line breaks of the prompt and breaks a long word', () => {
    expect(tag('approval-prompt')).toContain('whitespace-pre-wrap');
    expect(tag('approval-prompt')).toContain('break-words');
    expect(tag('approval-tool')).toContain('break-words');
    expect(tag('approval-agent')).toContain('break-words');
  });

  it('isolates each agent text against bidirectional control characters', () => {
    for (const id of ['approval-agent', 'approval-tool', 'approval-prompt', 'approval-args']) expect(tag(id), id).toContain('unicode-bidi:isolate');
  });
});

describe('ApprovalDetails state row', () => {
  it('shows the state by default', () => {
    expect(renderToStaticMarkup(<ApprovalDetails approval={VIEW} />)).toContain('data-testid="approval-state">open<');
  });

  it('leaves out the state row when the caller passes showState false', () => {
    expect(renderToStaticMarkup(<ApprovalDetails approval={VIEW} showState={false} />)).not.toContain('approval-state');
  });
});
