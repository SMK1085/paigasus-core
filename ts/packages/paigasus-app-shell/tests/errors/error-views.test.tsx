// SPDX-License-Identifier: Apache-2.0
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { CorrelationReference, SignInAgain } from '../../src/errors/error-reference';
import { ConsoleErrorView, ForbiddenView, FormErrorView, NotFoundView, PageErrorView, SectionErrorView } from '../../src/errors/error-views';
import { RootErrorView, RootNotFoundView } from '../../src/errors/root-views';
import { expectNoAxeViolations } from '../axe';
import { setPathname } from '../support/next-navigation-double';
import { inZone } from '../support/providers';

vi.mock('next/link', () => import('../support/next-link-double'));
vi.mock('next/navigation', () => import('../support/next-navigation-double'));

const BACK = { href: '/iam/orgs', label: 'Back to your organizations' } as const;

beforeEach(() => {
  setPathname('/orgs');
});

describe('SignInAgain', () => {
  it.each(['iam', 'gateway'])('links to the sign-in of the zone %s and keeps the path', (zone) => {
    render(inZone(<SignInAgain returnTo={`/${zone}/orgs/a?b=1`} />, { zone }));
    expect(screen.getByRole('link', { name: 'Sign in again' })).toHaveAttribute('href', `/${zone}/auth/login?returnTo=${encodeURIComponent(`/${zone}/orgs/a?b=1`)}`);
  });

  it('has no returnTo when there is no path', () => {
    render(inZone(<SignInAgain returnTo={null} />));
    const link = screen.getByRole('link', { name: 'Sign in again' });
    expect(link).toHaveAttribute('href', '/iam/auth/login');
    expect(link).not.toHaveAttribute('target');
  });

  it('opens a new tab with no opener handle when newTab is true', () => {
    render(inZone(<SignInAgain returnTo={null} newTab />));
    const link = screen.getByRole('link', { name: 'Sign in again' });
    expect(link).toHaveAttribute('target', '_blank');
    expect(link).toHaveAttribute('rel', 'noopener');
  });
});

describe('CorrelationReference', () => {
  it('renders nothing for a null id', () => {
    const { container } = render(<CorrelationReference id={null} />);
    expect(container).toBeEmptyDOMElement();
  });
});

describe('PageErrorView', () => {
  it('shows a page error with one h1 and its tail', async () => {
    render(inZone(<PageErrorView presentation="degraded" title="Not available" body="Try later." tail={<CorrelationReference id="c-1" />} />));
    expect(screen.getAllByRole('heading')).toHaveLength(1);
    expect(screen.getByRole('heading', { level: 1, name: 'Not available' })).toBeInTheDocument();
    expect(screen.getByTestId('page-error')).toHaveAttribute('data-presentation', 'degraded');
    expect(screen.getByTestId('correlation-id')).toHaveTextContent('c-1');
    await expectNoAxeViolations();
  });

  it('renders the EmptyState markup for the empty tone', () => {
    render(inZone(<PageErrorView presentation="disabled" tone="empty" title="Not enabled" body="Off." />));
    const heading = screen.getByRole('heading', { level: 1, name: 'Not enabled' });
    expect(heading.parentElement).toHaveClass('border-dashed');
  });
});

describe('SectionErrorView', () => {
  it('shows a section error at level 3', async () => {
    render(inZone(<SectionErrorView presentation="forbidden" title="Access denied" body="Ask an administrator." />));
    expect(screen.getByRole('heading', { level: 3 })).toBeInTheDocument();
    expect(screen.getByTestId('section-error')).toHaveAttribute('data-presentation', 'forbidden');
    await expectNoAxeViolations();
  });

  it('takes a level of 2 and the empty tone', () => {
    render(inZone(<SectionErrorView presentation="not-found" tone="empty" headingLevel={2} title="Nothing" body="None." />));
    expect(screen.getByRole('heading', { level: 2 }).parentElement).toHaveClass('border-dashed');
  });
});

describe('FormErrorView', () => {
  it('shows a form error as an alert, with the reference', async () => {
    render(inZone(<FormErrorView presentation="conflict" message="The slug is in use." detail="a, b" correlationId="c-2" />));
    expect(screen.getByRole('alert')).toHaveTextContent('The slug is in use.a, bReference: c-2');
    expect(screen.getByTestId('form-error')).toHaveAttribute('data-presentation', 'conflict');
    await expectNoAxeViolations();
  });

  it('shows a sign-in link and no reference for relogin', () => {
    render(inZone(<FormErrorView presentation="relogin" message="Sign in." correlationId="c-3" />));
    expect(screen.getByRole('link', { name: 'Sign in again' })).toHaveAttribute('href', `/iam/auth/login?returnTo=${encodeURIComponent('/iam/orgs')}`);
    expect(screen.queryByTestId('correlation-id')).toBeNull();
  });
});

describe('ForbiddenView', () => {
  it('shows one h1, the reference and a way back', async () => {
    render(inZone(<ForbiddenView title="Access denied" body="Ask." correlationId="c-4" back={BACK} />));
    expect(screen.getByRole('heading', { level: 1, name: 'Access denied' })).toBeInTheDocument();
    expect(screen.getByTestId('forbidden-view')).toHaveTextContent('Reference: c-4');
    expect(screen.getByRole('link', { name: BACK.label })).toHaveAttribute('href', '/orgs');
    await expectNoAxeViolations();
  });

  it('has no reference for a null id', () => {
    render(inZone(<ForbiddenView title="Access denied" body="Ask." correlationId={null} back={BACK} />));
    expect(screen.queryByTestId('correlation-id')).toBeNull();
  });
});

describe('NotFoundView', () => {
  it('shows the title and the body that a page gives it', () => {
    render(inZone(<NotFoundView back={BACK} title="Request not found" body="This request does not exist." />));
    expect(screen.getByRole('heading', { level: 1 }).textContent).toBe('Request not found');
    expect(screen.getByText('This request does not exist.')).toBeTruthy();
    expect(screen.queryByText('Page not found')).toBeNull();
  });

  it('shows the 404 view with a way back', async () => {
    render(inZone(<NotFoundView back={BACK} />));
    expect(screen.getByRole('heading', { level: 1, name: 'Page not found' })).toBeInTheDocument();
    expect(screen.getByTestId('not-found-view')).toHaveTextContent('The page does not exist, or you cannot see it.');
    expect(screen.getByRole('link', { name: BACK.label })).toBeInTheDocument();
    await expectNoAxeViolations();
  });
});

describe('ConsoleErrorView', () => {
  it('shows the digest and calls retry', async () => {
    const retry = vi.fn();
    render(inZone(<ConsoleErrorView title="Something failed" body="Try again later." digest="d-1" retry={retry} />));
    expect(screen.getByRole('heading', { level: 1, name: 'Something failed' })).toBeInTheDocument();
    expect(screen.getByTestId('console-error')).toHaveTextContent('Reference: d-1');
    await userEvent.click(screen.getByRole('button', { name: 'Try again' }));
    expect(retry).toHaveBeenCalledTimes(1);
    await expectNoAxeViolations();
  });

  it('has no reference without a digest', () => {
    render(inZone(<ConsoleErrorView title="Something failed" body="Later." retry={() => undefined} />));
    expect(screen.getByTestId('console-error')).not.toHaveTextContent('Reference');
  });
});

describe('the root views, with no provider', () => {
  it('RootErrorView shows the digest, calls retry and links to the start page', async () => {
    const retry = vi.fn();
    render(<RootErrorView title="Something failed" body="Later." digest="d-2" retry={retry} homeHref="/iam/" />);
    expect(screen.getByRole('main')).toHaveAttribute('data-testid', 'root-error');
    expect(screen.getByRole('heading', { level: 1, name: 'Something failed' })).toBeInTheDocument();
    expect(screen.getByRole('main')).toHaveTextContent('Reference: d-2');
    expect(screen.getByRole('link', { name: 'Go to the start page' })).toHaveAttribute('href', '/iam/');
    await userEvent.click(screen.getByRole('button', { name: 'Try again' }));
    expect(retry).toHaveBeenCalledTimes(1);
    await expectNoAxeViolations();
  });

  it('renders the root views with no provider', async () => {
    render(<RootNotFoundView homeHref="/iam/" />);
    expect(screen.getByRole('main')).toHaveAttribute('data-testid', 'root-not-found');
    expect(screen.getByRole('heading', { level: 1, name: 'Page not found' })).toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'Go to the start page' })).toHaveAttribute('href', '/iam/');
    await expectNoAxeViolations();
  });
});
