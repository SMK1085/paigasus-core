// SPDX-License-Identifier: Apache-2.0
//
// SMA-986: the two files that the REAL gateway needs at boot. `model_credentials.private_key_files`
// names a raw 32-byte X25519 private key, and `iam.service_credential_file` names the file of the
// gateway service credential. The gateway reads a path only, so the e2e tier writes both into a new
// temporary directory and removes it at the end. It never writes into a build tree (SMA-655): that is
// why this file is the one entry of ALLOWED_EXCEPTIONS in tests/unit/e2e-read-only.test.ts.
//
// The key is a throwaway test key that each run makes. No key is in the repository.
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { makeKeyPair } from './model-routes';

/** The service credential that the fake IAM receives. It answers every caller, so the value is a label only. */
export const GATEWAY_SERVICE_CREDENTIAL = 'pgs_e2e_gateway_service_credential';

export type GatewaySecrets = {
  readonly modelKeyFile: string;
  readonly serviceCredentialFile: string;
  /** The public key of the gateway key: the fake IAM seals the vendor key to it. */
  readonly publicKey: Buffer;
  /** The same key as a file, for a real IAM (`model_credentials.recipient_public_key_file`). */
  readonly publicKeyFile: string;
  /** The policy directory of a gateway with `tool_policy.source.kind = "file"` (SMA-1174). It holds an
   * empty floor: with no floor file the policy is not available, and no judge call goes out. */
  readonly policyDir: string;
  /** Replaces the credential with the API key that a real IAM issued (SMA-1159). */
  setServiceCredential(token: string): void;
  remove(): void;
};

/** Makes a new key pair and writes the gateway files into a new temporary directory (mode 0600). */
export function writeGatewaySecrets(): GatewaySecrets {
  const dir = mkdtempSync(path.join(tmpdir(), 'paigasus-e2e-gateway-'));
  const { privateKey, publicKey } = makeKeyPair();
  const modelKeyFile = path.join(dir, 'model-key-1');
  const serviceCredentialFile = path.join(dir, 'iam-service-credential');
  writeFileSync(modelKeyFile, privateKey, { mode: 0o600 });
  writeFileSync(serviceCredentialFile, GATEWAY_SERVICE_CREDENTIAL, { mode: 0o600 });
  const publicKeyFile = path.join(dir, 'model-key-1.pub');
  writeFileSync(publicKeyFile, publicKey, { mode: 0o600 });
  const policyDir = path.join(dir, 'policies');
  mkdirSync(policyDir);
  writeFileSync(path.join(policyDir, 'floor.cedar'), '');
  return {
    policyDir,
    modelKeyFile,
    serviceCredentialFile,
    publicKey,
    publicKeyFile,
    setServiceCredential: (token) => writeFileSync(serviceCredentialFile, token, { mode: 0o600 }),
    remove: () => rmSync(dir, { recursive: true, force: true }),
  };
}
