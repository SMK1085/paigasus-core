// SPDX-License-Identifier: Apache-2.0
//
// PAIGASUS_IAM_GRPC_CA_PATH (SMA-972, spec § 7): the CA that a console trusts for its IAM gRPC
// connection, when IAM serves TLS with a certificate of a private CA. The three zones spread
// `iamGrpcCaShape` into their one defineRuntimeConfig call. The file is read during the config
// parse only, never at module load: `next build` parses no runtime config.
//
// PAIGASUS_AGENTS_GRPC_CA_PATH (SMA-1064): the same for the gRPC connection to the agent host.
// gateway-console and agents-console spread `agentsGrpcCaShape` too.
//
// PAIGASUS_GATEWAY_GRPC_CA_PATH (SMA-1149): the same for the gRPC connection to the gateway.
// gateway-console spreads `gatewayGrpcCaShape`.
//
// Each CA REPLACES the default roots for its own connection, and it applies to no other connection.
//
// This module is its own entry, `@paigasus/console-core/iam-ca`, and the main entry does not export
// it. The public `/healthz` route of each zone parses the config, and it must not load the kernel.
//
// No message here holds file content. @paigasus/next-config renders only the issue code for these
// keys, so a container log names the variable and not the cause.
import 'server-only';
import { X509Certificate } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { isAbsolute } from 'node:path';
import { z } from 'zod';

const BEGIN = '-----BEGIN';
const BEGIN_CERTIFICATE = '-----BEGIN CERTIFICATE-----';
const CERTIFICATE_BLOCK = /-----BEGIN CERTIFICATE-----[\s\S]*?-----END CERTIFICATE-----/g;
const END_CERTIFICATE = /-----END CERTIFICATE-----/gi;

/** The number of times `marker` is in `text`. */
function count(text: string, marker: string): number {
  return text.split(marker).length - 1;
}

/** The certificate as clean PEM, or null when it cannot be read. */
function cleanPem(block: string): string | null {
  try {
    return new X509Certificate(block).toString().trimEnd();
  } catch {
    // The parse error is dropped: it must not reach a message or a log.
    return null;
  }
}

/**
 * The certificates of the CA file `text` as clean PEM, or why the file is not acceptable. The dates
 * are not checked, because the TLS client judges them.
 *
 * TLS gets this rebuilt text and never the text of the file. OpenSSL stops at the first block that
 * it cannot read and Node reports nothing, so the file text could silently give fewer CAs than a
 * check of each block shows. No block may be dropped here either: each BEGIN marker of the file must
 * be a certificate that parsed. Each END CERTIFICATE marker, in any case, must end one of them: a
 * block with a damaged BEGIN marker would otherwise be dropped in silence.
 */
function readCa(text: string): { pem: string } | { problem: string } {
  if (text.includes('PRIVATE KEY')) return { problem: 'must not hold a private key' };
  const begins = count(text, BEGIN_CERTIFICATE);
  if (count(text, BEGIN) !== begins) return { problem: 'must hold no PEM block other than CERTIFICATE' };
  const certificates = (text.match(CERTIFICATE_BLOCK) ?? []).map(cleanPem).filter((pem) => pem !== null);
  const ends = (text.match(END_CERTIFICATE) ?? []).length;
  if (certificates.length !== begins || certificates.length !== ends) return { problem: 'holds a certificate that cannot be read' };
  if (certificates.length === 0) return { problem: 'must hold a PEM certificate' };
  return { pem: `${certificates.join('\n')}\n` };
}

/** The absolute path of a PEM file, transformed to the path and the certificates of the file. */
const caFile = z.string().transform((path, ctx): { path: string; pem: string } => {
  const refuse = (message: string): never => {
    ctx.addIssue({ code: 'custom', message });
    return z.NEVER;
  };
  // The empty value is not absolute, so it is refused here and never read as "not set".
  if (!isAbsolute(path)) return refuse('must be an absolute path');
  let text: string;
  try {
    text = readFileSync(path, 'utf8');
  } catch {
    return refuse('names a file that cannot be read');
  }
  const ca = readCa(text);
  return 'problem' in ca ? refuse(ca.problem) : { path, pem: ca.pem };
});

export const iamGrpcCaShape = {
  PAIGASUS_IAM_GRPC_CA_PATH: caFile.optional(),
};

export const agentsGrpcCaShape = {
  PAIGASUS_AGENTS_GRPC_CA_PATH: caFile.optional(),
};

export const gatewayGrpcCaShape = {
  PAIGASUS_GATEWAY_GRPC_CA_PATH: caFile.optional(),
};
