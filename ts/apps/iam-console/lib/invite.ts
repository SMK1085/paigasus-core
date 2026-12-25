// SPDX-License-Identifier: Apache-2.0
//
// The invite link (SMA-974 spec § 9). SERVER-ONLY: the link takes its origin from the auth runtime. The link
// token is a secret: it travels in the path of the link and in a header from the accept page, never in a query.
import 'server-only';
import { authRuntime } from './auth';
import { IAM_BASE_PATH } from './nav';

/** The accept page, basePath-relative. */
export const INVITE_PATH = '/invite';
/** The header that carries the token from the accept page to IAM's preview and accept. */
export const INVITE_TOKEN_HEADER = 'x-paigasus-invite-token';

const TOKEN_SHAPE = /^[A-Za-z0-9_-]{43}$/;

/** 32 random bytes in unpadded base64url. A token of another shape never reaches IAM. */
export function isInviteTokenShape(token: string): boolean {
  return TOKEN_SHAPE.test(token);
}

/** The link that the admin sends: the public origin of the console, the zone prefix and the token. */
export async function inviteLink(token: string): Promise<string> {
  return `${(await authRuntime()).publicOrigin}${IAM_BASE_PATH}${INVITE_PATH}/${token}`;
}
