// SPDX-License-Identifier: Apache-2.0
//
// The last part of PageError and SectionError: a "Sign in again" link for `relogin`, else the
// correlation id. It never shows the message of a service.
//
// It is an async FUNCTION that its caller awaits, not a JSX component. So PageError and SectionError
// return a fully resolved tree, which the synchronous renderToStaticMarkup of a unit test can render.
import type { ReactElement } from 'react';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { requestPath } from '@paigasus/console-core';
import { CorrelationReference, SignInAgain } from './error-reference';

export async function errorTail(error: PaigasusError): Promise<ReactElement> {
  return error.presentation === 'relogin' ? <SignInAgain returnTo={await requestPath()} /> : <CorrelationReference id={error.correlationId} />;
}
