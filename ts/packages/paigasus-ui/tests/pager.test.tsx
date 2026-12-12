// SPDX-License-Identifier: Apache-2.0
import { render, screen } from '@testing-library/react';
import type { ReactElement } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { expectNoAxeViolations } from './axe';
import { LinkProvider, type LinkProps } from '../src/nav/link';
import { Pager } from '../src/components/pager';

describe('Pager', () => {
  it('renders nothing when both hrefs are null', () => {
    const { container } = render(<Pager label="Pages" previousHref={null} nextHref={null} />);
    expect(container).toBeEmptyDOMElement();
  });

  it('renders only Next on the first page', () => {
    render(<Pager label="Pages" previousHref={null} nextHref="/x?offset=50" />);
    expect(screen.getByRole('navigation', { name: 'Pages' })).toBeInTheDocument();
    expect(screen.queryByRole('link', { name: 'Previous' })).toBeNull();
    expect(screen.getByRole('link', { name: 'Next' })).toHaveAttribute('href', '/x?offset=50');
  });

  it('renders Previous and Next in the middle', () => {
    render(<Pager label="Pages" previousHref="/x" nextHref="/x?offset=100" />);
    expect(screen.getByRole('link', { name: 'Previous' })).toHaveAttribute('href', '/x');
    expect(screen.getByRole('link', { name: 'Next' })).toHaveAttribute('href', '/x?offset=100');
  });

  it('uses the custom labels', () => {
    render(<Pager label="Pages" previousHref="/a" nextHref="/b" previousLabel="First page" nextLabel="Later" />);
    expect(screen.getByRole('link', { name: 'First page' })).toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'Later' })).toBeInTheDocument();
  });

  it('passes prefetch to the injected link', () => {
    const spy = vi.fn((props: LinkProps): ReactElement => <a href={props.href}>{props.children}</a>);
    render(
      <LinkProvider link={spy}>
        <Pager label="Pages" previousHref="/a" nextHref="/b" prefetch={false} />
      </LinkProvider>,
    );
    expect(spy).toHaveBeenCalled();
    for (const call of spy.mock.calls) expect(call[0]).toMatchObject({ prefetch: false });
  });

  it('does not pass prefetch when it is not set', () => {
    const spy = vi.fn((props: LinkProps): ReactElement => <a href={props.href}>{props.children}</a>);
    render(
      <LinkProvider link={spy}>
        <Pager label="Pages" previousHref="/a" nextHref="/b" />
      </LinkProvider>,
    );
    for (const call of spy.mock.calls) expect(call[0]).not.toHaveProperty('prefetch');
  });

  it('has no axe violations', async () => {
    render(<Pager label="Pages" previousHref="/a" nextHref="/b" />);
    await expectNoAxeViolations();
  });
});
