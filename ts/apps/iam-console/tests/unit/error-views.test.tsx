// SPDX-License-Identifier: Apache-2.0
//
// The three error views and the 403 view (spec § 6.1, § 6.2). Server components are async
// functions here, so a test awaits them and renders the element they return.
import type { ReactElement, ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import type { PaigasusError, Presentation } from '@paigasus/sdk/errors/types';
import Forbidden, { metadata as forbiddenMetadata } from '../../app/(console)/forbidden';
import ConsoleNotFound, { metadata as notFoundMetadata } from '../../app/(console)/not-found';
import RootNotFound, { metadata as rootNotFoundMetadata } from '../../app/not-found';
import { FORBIDDEN_VIEW_CORRELATION } from '@paigasus/console-core';
import { DEAD_LETTER_GONE, PRESENTATION_COPY } from '../../app/_components/error-copy';
import { FormError } from '../../app/_components/form-error';
import { PageError } from '../../app/_components/page-error';
import { SectionError } from '../../app/_components/section-error';
import { setRequestHeaders } from '../support/next-headers';

// next/link needs the App Router's context, which a static render does not have.
vi.mock('next/link', () => ({
  default: ({ href, children, ...rest }: { href: string; children?: ReactNode }) => (
    <a href={href} {...rest}>
      {children}
    </a>
  ),
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs/abc' }));

const CID = '0198f2c1-8888-7000-8000-00000000abcd';

function errorWith(presentation: Presentation): PaigasusError {
  return {
    presentation,
    domain: null,
    reason: null,
    rawReason: null,
    rawDomain: null,
    message: 'IAM text that must never show',
    correlationId: CID,
    requestId: null,
    retryable: false,
    metadata: {},
    transport: { kind: 'grpc', code: 7, codeName: 'PermissionDenied' },
  };
}

function render(element: ReactElement): string {
  return renderToStaticMarkup(
    <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
      {element}
    </ZoneProvider>,
  );
}

describe('PageError', () => {
  it('calls forbidden() for a forbidden read, so Next answers 403', async () => {
    await expect(PageError({ error: errorWith('forbidden') })).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;403' });
  });

  it('calls notFound() for a not-found read', async () => {
    await expect(PageError({ error: errorWith('not-found') })).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;404' });
  });

  it.each(['degraded', 'generic', 'conflict', 'invalid-input', 'rate-limited', 'quota-exhausted'] as const)('renders ErrorState with the correlation id for %s', async (presentation) => {
    const html = render(await PageError({ error: errorWith(presentation) }));
    expect(html).toContain(CID);
    expect(html).not.toContain('IAM text');
  });

  it('renders the quota-exhausted copy, which never says "try again"', async () => {
    const html = render(await PageError({ error: errorWith('quota-exhausted') }));
    expect(html).toContain('Usage limit reached');
    expect(html).toContain('Ask an administrator');
    expect(html).not.toContain('try again');
  });

  it('renders the "not enabled" EmptyState for disabled', async () => {
    const html = render(await PageError({ error: errorWith('disabled') }));
    expect(html).toContain('This feature is not enabled on this IAM');
  });

  it('renders a "Sign in again" LINK with a returnTo for relogin, never a redirect', async () => {
    setRequestHeaders({ 'x-paigasus-request-path': '/iam/orgs/abc' });
    const html = render(await PageError({ error: errorWith('relogin') }));
    expect(html).toContain('href="/iam/auth/login?returnTo=%2Fiam%2Forgs%2Fabc"');
  });
});

describe('SectionError', () => {
  it('renders a forbidden section inline, with the correlation id, and does not throw', async () => {
    const html = render(await SectionError({ error: errorWith('forbidden') }));
    expect(html).toContain('data-presentation="forbidden"');
    expect(html).toContain(CID);
  });

  it('renders a not-found section inline', async () => {
    const html = render(await SectionError({ error: errorWith('not-found') }));
    expect(html).toContain('data-presentation="not-found"');
  });
});

describe('FormError', () => {
  it('renders nothing without an error', () => {
    expect(render(<FormError error={null} />)).toBe('');
  });

  it('renders an alert with the copy and the correlation id, never IAM’s message', () => {
    const html = render(<FormError error={errorWith('forbidden')} />);
    expect(html).toContain('role="alert"');
    expect(html).toContain(CID);
    expect(html).not.toContain('IAM text');
  });

  it('keeps the basePath in the returnTo of its "Sign in again" link', () => {
    const html = render(<FormError error={errorWith('relogin')} />);
    expect(html).toContain('href="/iam/auth/login?returnTo=%2Fiam%2Forgs%2Fabc"');
  });

  // SMA-629 spec § 6.5: `message` replaces the copy only when it is set, and the id stays.
  it('shows the message prop instead of the copy, and keeps the correlation id', () => {
    const html = render(<FormError error={errorWith('not-found')} message={DEAD_LETTER_GONE} />);
    expect(html).toContain(DEAD_LETTER_GONE);
    expect(html).not.toContain(PRESENTATION_COPY['not-found'].body);
    expect(html).toContain(CID);
  });

  it('shows the copy when message is undefined', () => {
    const html = render(<FormError error={errorWith('not-found')} message={undefined} />);
    expect(html).toContain(PRESENTATION_COPY['not-found'].body);
  });
});

describe('the 403 view', () => {
  it('always shows the fixed copy and a way back', async () => {
    const html = render(await Forbidden());
    expect(html).toContain('data-testid="forbidden-view"');
    expect(html).toContain('href="/orgs"');
    expect(html).not.toContain('data-testid="correlation-id"');
  });

  // ONE case for both values of the constant, so no case is ever skipped. In 'header' mode it fails
  // when the view stops reading the header; in 'fallback' mode it fails when the view shows the id.
  it('shows the correlation id proxy.ts set in header mode, and no id in fallback mode (spec § 6.2)', async () => {
    setRequestHeaders({ 'paigasus-correlation-id': CID });
    const html = render(await Forbidden());
    if (FORBIDDEN_VIEW_CORRELATION === 'header') {
      expect(html).toContain(`data-testid="correlation-id">${CID}<`);
    } else {
      expect(html).not.toContain(CID);
    }
  });
});

describe('the shared error views (SMA-1111)', () => {
  it('shows a page error as the h1 of the page', async () => {
    const html = render(await PageError({ error: errorWith('degraded') }));
    expect(html.match(/<h1/g)).toHaveLength(1);
  });

  it('shows a section error below the heading of its card', async () => {
    const html = render(await SectionError({ error: errorWith('degraded') }));
    expect(html).toContain('<h3');
    expect(html).not.toMatch(/<h[12]/);
  });

  it('has a 404 view with the way back of this console', () => {
    const html = render(<ConsoleNotFound />);
    expect(html).toContain('data-testid="not-found-view"');
    expect(html).toContain('Page not found');
    expect(html).toContain('href="/orgs"');
    expect(html).toContain('Back to your organizations');
  });

  it('has a root 404 view that needs no ZoneProvider', () => {
    const html = renderToStaticMarkup(<RootNotFound />);
    expect(html).toContain('data-testid="root-not-found"');
    expect(html).toContain('href="/iam/"');
  });

  it('sets the titles of the 403 and the 404 views', () => {
    expect(forbiddenMetadata).toEqual({ title: 'Access denied' });
    expect(notFoundMetadata).toEqual({ title: 'Page not found' });
    expect(rootNotFoundMetadata).toEqual({ title: { absolute: 'Page not found · Paigasus IAM' } });
  });
});
