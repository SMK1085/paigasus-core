// SPDX-License-Identifier: Apache-2.0
//
// The ONE call of this app to defineRuntimeConfig. It composes three parts into one schema and one
// parse: the shape of @paigasus/auth, the shape of @paigasus/discovery, and the two gRPC addresses
// that this app owns.
//
// No accessor runs at module scope. getRuntimeConfig() throws during `next build`
// (phase-production-build). So a module-scope read fails the build, and does not put the environment
// of the builder into the image.
import 'server-only';
import { z } from 'zod';
import { authEnvShape } from '@paigasus/auth/server';
import { agentsGrpcCaShape, iamGrpcCaShape } from '@paigasus/console-core/iam-ca';
import { discoveryEnvShape } from '@paigasus/discovery/server';
import { defineRuntimeConfig } from '@paigasus/next-config/runtime';

/** Why `value` is not an acceptable gRPC address, or null when it is. */
function grpcUrlProblem(value: string): string | null {
  if (!URL.canParse(value)) return 'must be an absolute URL';
  const url = new URL(value);
  if (url.protocol !== 'http:' && url.protocol !== 'https:') return 'must use http: or https:';
  if (url.username !== '' || url.password !== '') return 'must not carry credentials';
  if (url.search !== '' || url.hash !== '') return 'must not carry a query or a fragment';
  return null;
}

/**
 * A gRPC address. IAM and the agent host each listen on two addresses: HTTP, which discovery probes
 * and PAIGASUS_SERVICES holds, and gRPC, which the SDK calls. So the gRPC address is a separate key.
 *
 * One transform, not a chain of refines: zod 4 runs every refine, so a refine that calls `new URL`
 * after a failed `URL.canParse` refine would THROW. The result is `<origin><path>` with no trailing
 * slash, the form that @paigasus/discovery gives its addresses. The message never holds the value.
 */
const grpcUrl = z.string().transform((value, ctx) => {
  const problem = grpcUrlProblem(value);
  if (problem !== null) {
    ctx.addIssue({ code: 'custom', message: problem });
    return z.NEVER;
  }
  const url = new URL(value);
  return `${url.origin}${url.pathname.replace(/\/+$/, '')}`;
});

/**
 * The services that this zone cannot run without. It calls IAM for every session, and the
 * console pages call the agent host. A `gateway` entry is optional: the console switcher and the call page
 * of an external agent read it, and without it the call page shows an explanation.
 */
const REQUIRED_SERVICES = ['iam', 'agents'] as const;

/** The service map of discovery, plus the rule above. ONE refine reports every missing entry. */
const servicesWithIamAndAgents = discoveryEnvShape.PAIGASUS_SERVICES.superRefine((services, ctx) => {
  for (const name of REQUIRED_SERVICES) {
    // `path: [name]` puts the service name into the PATH of the issue. @paigasus/next-config renders
    // this issue as `<path>: custom` and drops the message, so the path is what names the service.
    if (!Object.hasOwn(services, name)) ctx.addIssue({ code: 'custom', path: [name], message: `must contain a "${name}" entry` });
  }
});

export const { getRuntimeConfig, getPublicConfig } = defineRuntimeConfig({
  ...authEnvShape,
  ...discoveryEnvShape,
  PAIGASUS_SERVICES: servicesWithIamAndAgents,
  PAIGASUS_IAM_GRPC_URL: grpcUrl,
  // The CA file of the IAM gRPC connection (SMA-972). Optional: unset trusts the default roots.
  ...iamGrpcCaShape,
  PAIGASUS_AGENTS_GRPC_URL: grpcUrl,
  // The CA file of the agent host's gRPC connection (SMA-1064). Optional: unset trusts the default roots.
  ...agentsGrpcCaShape,
});
