// SPDX-License-Identifier: Apache-2.0
'use client';

// The markup of the error views of the consoles. They take plain props: this package does not read
// a PaigasusError or a request header. Each app has short adapters that do that.
import { usePathname } from 'next/navigation';
import type { ReactElement, ReactNode } from 'react';
import { EmptyState, ErrorState } from '@paigasus/ui';
import { useZone } from '../zone/context';
import { ZoneLink } from '../zone/zone-link';
import { CorrelationReference, SignInAgain } from './error-reference';

export type ErrorViewProps = {
  readonly presentation: string;
  readonly title: string;
  readonly body: string;
  /** 'empty' for a state that is not a fault. Default 'error'. */
  readonly tone?: 'error' | 'empty';
  /** The reference or the sign-in link. */
  readonly tail?: ReactNode;
};

function stateOf({ title, body, tone = 'error' }: ErrorViewProps, headingLevel: 1 | 2 | 3): ReactElement {
  const State = tone === 'empty' ? EmptyState : ErrorState;
  return <State headingLevel={headingLevel} title={title} description={body} />;
}

/** The whole page failed. The adapter of the app calls forbidden() and notFound() before this. */
export function PageErrorView(props: ErrorViewProps): ReactElement {
  return (
    <section className="p-8" data-testid="page-error" data-presentation={props.presentation}>
      {stateOf(props, 1)}
      {props.tail}
    </section>
  );
}

export type SectionErrorViewProps = ErrorViewProps & { readonly headingLevel?: 2 | 3 };

/** One section of a page failed. The rest of the page stays. */
export function SectionErrorView(props: SectionErrorViewProps): ReactElement {
  return (
    <div data-testid="section-error" data-presentation={props.presentation}>
      {stateOf(props, props.headingLevel ?? 3)}
      {props.tail}
    </div>
  );
}

export type FormErrorViewProps = {
  readonly presentation: string;
  readonly message: string;
  readonly detail?: string | undefined;
  readonly correlationId: string | null;
};

/** A Server Action failed. 'relogin' shows the sign-in link in place of the reference. */
export function FormErrorView({ presentation, message, detail, correlationId }: FormErrorViewProps): ReactElement {
  const pathname = usePathname();
  const { basePath } = useZone();
  return (
    <div role="alert" data-testid="form-error" data-presentation={presentation} className="text-destructive mt-2 text-sm">
      <p>{message}</p>
      {detail === undefined ? null : <p className="wrap-anywhere">{detail}</p>}
      {/* usePathname() has no basePath, and returnTo must keep it. */}
      {presentation === 'relogin' ? <SignInAgain returnTo={`${basePath}${pathname}`} /> : <CorrelationReference id={correlationId} />}
    </div>
  );
}

export type BackLink = { readonly href: string; readonly label: string };

function BackToLink({ back }: { readonly back: BackLink }): ReactElement {
  return (
    <ZoneLink href={back.href} className="mt-4 inline-block text-sm underline">
      {back.label}
    </ZoneLink>
  );
}

export type ForbiddenViewProps = {
  readonly title: string;
  readonly body: string;
  readonly correlationId: string | null;
  readonly back: BackLink;
};

/** The 403 view, inside the shell. It never shows the message of a service. */
export function ForbiddenView({ title, body, correlationId, back }: ForbiddenViewProps): ReactElement {
  return (
    <section className="p-8" data-testid="forbidden-view">
      <ErrorState headingLevel={1} title={title} description={body} />
      <CorrelationReference id={correlationId} />
      <BackToLink back={back} />
    </section>
  );
}

export type NotFoundViewProps = { readonly back: BackLink; readonly title?: string; readonly body?: string };

/**
 * The 404 view, inside the shell. The second half of the default text is necessary: some pages answer
 * 404 to hide that an object exists. A page with its own object can name it in `title` and `body`.
 */
export function NotFoundView({ back, title = 'Page not found', body = 'The page does not exist, or you cannot see it.' }: NotFoundViewProps): ReactElement {
  return (
    <section className="p-8" data-testid="not-found-view">
      <EmptyState headingLevel={1} title={title} description={body} />
      <BackToLink back={back} />
    </section>
  );
}

export type ConsoleErrorViewProps = {
  readonly title: string;
  readonly body: string;
  readonly digest?: string | undefined;
  readonly retry: () => void;
};

/**
 * The body of an error boundary. It shows the digest of Next as the reference, never the error
 * message: a message can carry internal detail.
 */
export function ConsoleErrorView({ title, body, digest, retry }: ConsoleErrorViewProps): ReactElement {
  return (
    <section className="p-8" data-testid="console-error">
      <ErrorState headingLevel={1} title={title} description={body} retry={retry} />
      {digest === undefined ? null : (
        <p className="text-muted-foreground mt-2 text-xs">
          Reference: <code>{digest}</code>
        </p>
      )}
    </section>
  );
}
