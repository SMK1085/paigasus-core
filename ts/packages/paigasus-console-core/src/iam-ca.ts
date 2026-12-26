// SPDX-License-Identifier: Apache-2.0
//
// PAIGASUS_IAM_GRPC_CA_PATH (SMA-972, spec § 7): the CA that a console trusts for its IAM gRPC
// connection, when IAM serves TLS with a certificate of a private CA. The three zones spread
// `iamGrpcCaShape` into their one defineRuntimeConfig call. The file is read during the config
// parse only, never at module load: `next build` parses no runtime config.
//
// The CA REPLACES the default roots for the IAM connection, and it applies to no other connection.
// The transports to the agent host get no CA.
//
// No message here holds file content. @paigasus/next-config renders only the issue code for this
// key, so a container log names the variable and not the cause.
import 'server-only';
import { X509Certificate } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { isAbsolute } from 'node:path';
import { z } from 'zod';

const BEGIN_CERTIFICATE = '-----BEGIN CERTIFICATE-----';
const END_CERTIFICATE = '-----END CERTIFICATE-----';
/** Each PEM label of a private key: plain, `RSA`, `EC`, `ENCRYPTED` and `OPENSSH`. */
const PRIVATE_KEY_BEGIN = /-----BEGIN [^\r\n]*PRIVATE KEY/;

function parses(certificate: string): boolean {
  try {
    new X509Certificate(certificate);
    return true;
  } catch {
    // The parse error is dropped: it must not reach a message or a log.
    return false;
  }
}

/**
 * Why `pem` is not an acceptable CA file, or null when it is. Each certificate block must parse:
 * one bad block refuses the file. The dates are not checked, because the TLS client judges them.
 */
function caProblem(pem: string): string | null {
  if (PRIVATE_KEY_BEGIN.test(pem)) return 'must not hold a private key';
  const parts = pem.split(BEGIN_CERTIFICATE);
  if (parts.length === 1) return 'must hold a PEM certificate';
  // Node's TLS reads a block only from the start of a line. It skips any other one without a word.
  if (parts.slice(0, -1).some((before) => before !== '' && !before.endsWith('\n'))) return 'holds a certificate that does not start a line';
  for (const block of parts.slice(1)) {
    const end = block.indexOf(END_CERTIFICATE);
    if (end === -1 || !parses(`${BEGIN_CERTIFICATE}${block.slice(0, end)}${END_CERTIFICATE}`)) return 'holds a certificate that cannot be read';
  }
  return null;
}

/** The absolute path of a PEM file, transformed to the path and the text of the file. */
const caFile = z.string().transform((path, ctx): { path: string; pem: string } => {
  const refuse = (message: string): never => {
    ctx.addIssue({ code: 'custom', message });
    return z.NEVER;
  };
  // The empty value is not absolute, so it is refused here and never read as "not set".
  if (!isAbsolute(path)) return refuse('must be an absolute path');
  let pem: string;
  try {
    pem = readFileSync(path, 'utf8');
  } catch {
    return refuse('names a file that cannot be read');
  }
  const problem = caProblem(pem);
  return problem === null ? { path, pem } : refuse(problem);
});

export const iamGrpcCaShape = {
  PAIGASUS_IAM_GRPC_CA_PATH: caFile.optional(),
};
