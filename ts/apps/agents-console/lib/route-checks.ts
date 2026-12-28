// SPDX-License-Identifier: Apache-2.0
//
// The local checks of the route handler of this zone (SMA-1069): the Origin and media-type checks and the
// bounded body reader. gateway-console has the same file. A copy for each app is the convention.
import 'server-only';

export function originOf(value: string | null): string | null {
  if (value === null || !URL.canParse(value)) return null;
  return new URL(value).origin;
}

export function mediaTypeOf(headers: Headers): string {
  return (headers.get('content-type') ?? '').split(';')[0]?.trim().toLowerCase() ?? '';
}

export type BodyRead = { readonly ok: true; readonly text: string } | { readonly ok: false; readonly tooLarge: boolean };

/** Reads at most `max` bytes. A declared or a counted size over it is `tooLarge`; a read failure is not. */
export async function readBounded(message: { readonly headers: Headers; readonly body: ReadableStream<Uint8Array> | null }, max: number): Promise<BodyRead> {
  const declared = message.headers.get('content-length');
  if (declared !== null && Number(declared) > max) {
    // An unread body can hold the connection.
    void message.body?.cancel().catch(() => undefined);
    return { ok: false, tooLarge: true };
  }
  if (message.body === null) return { ok: true, text: '' };
  const reader = message.body.getReader();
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
  return { ok: true, text: Buffer.concat(chunks, total).toString('utf8') };
}
