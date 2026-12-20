// SPDX-License-Identifier: Apache-2.0
import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { expectNoAxeViolations } from './axe';
import { Card, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from '../src/components/card';

describe('Card', () => {
  it('renders its parts and passes props through', () => {
    render(
      <Card data-testid="card" aria-labelledby="t" className="extra">
        <CardHeader>
          <CardTitle id="t">Title</CardTitle>
          <CardDescription>Description</CardDescription>
        </CardHeader>
        <CardContent>Body</CardContent>
        <CardFooter>Footer</CardFooter>
      </Card>,
    );
    const card = screen.getByTestId('card');
    expect(card).toHaveAttribute('aria-labelledby', 't');
    expect(card).toHaveClass('extra', 'bg-card', 'text-card-foreground');
    expect(card).not.toHaveClass('bg-background');
    expect(screen.getByRole('heading', { name: 'Title' })).toBeInTheDocument();
    for (const text of ['Description', 'Body', 'Footer']) expect(screen.getByText(text)).toBeInTheDocument();
  });

  it('has no axe violations', async () => {
    render(
      <Card>
        <CardHeader>
          <CardTitle>Title</CardTitle>
        </CardHeader>
        <CardContent>Body</CardContent>
      </Card>,
    );
    await expectNoAxeViolations();
  });
});
