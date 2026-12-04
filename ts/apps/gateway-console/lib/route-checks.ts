// SPDX-License-Identifier: Apache-2.0
//
// The local checks and helpers that every BFF route of this zone shares (SMA-802 P3): the Origin
// and media-type checks, the bounded body reader, the local error builders and the scrub rule.
// Moved out of chat-route.ts with no change of behaviour.
import 'server-only';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors';
import { neverReachedIam } from '@paigasus/console-core';

export const CORRELATION_HEADER = 'paigasus-correlation-id';

export function localError(
  status: number,
  presentation: PaigasusError['presentation'],
  message: string,
  correlationId: string | null,
  reason: ErrorReason | null = null,
  rawReason: string | null = null,
): PaigasusError {
  return { ...neverReachedIam({ presentation, message, transport: { kind: 'http', status } }), reason, rawReason, correlationId };
}

export function errorResponse(status: number, error: PaigasusError, correlationId: string | null): Response {
  const headers = new Headers({ 'cache-control': 'no-store' });
  if (correlationId !== null) headers.set(CORRELATION_HEADER, correlationId);
  return Response.json({ error }, { status, headers });
}

export function originOf(value: string | null): string | null {
  if (value === null || !URL.canParse(value)) return null;
  return new URL(value).origin;
}

export function mediaTypeOf(request: Request): string {
  return (request.headers.get('content-type') ?? '').split(';')[0]?.trim().toLowerCase() ?? '';
}

export type BodyRead = { readonly ok: true; readonly text: string } | { readonly ok: false; readonly tooLarge: boolean };

/** Reads at most `max` bytes. A declared or a counted size over it is 413; a read failure is not. */
export async function readBounded(request: Request, max: number): Promise<BodyRead> {
  const declared = request.headers.get('content-length');
  if (declared !== null && Number(declared) > max) return { ok: false, tooLarge: true };
  if (request.body === null) return { ok: true, text: '' };
  const reader = request.body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      total += value.byteLength;
      if (total > max) {
        await reader.cancel();
        return { ok: false, tooLarge: true };
      }
      chunks.push(value);
    }
  } catch {
    return { ok: false, tooLarge: false };
  }
  const all = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    all.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return { ok: true, text: new TextDecoder().decode(all) };
}

/** An HTTP error whose body was not a Paigasus envelope keeps its id but loses the upstream text. The caller names the replacement text. */
export function scrub(error: PaigasusError, message: string): PaigasusError {
  return error.transport.kind === 'http' && error.reason === null ? { ...error, message } : error;
}

export function withCorrelation(error: PaigasusError, correlationId: string | null): PaigasusError {
  return error.correlationId === null ? { ...error, correlationId } : error;
}
