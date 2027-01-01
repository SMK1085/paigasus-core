// SPDX-License-Identifier: Apache-2.0
//
// The tenancy, the people and the models of the usage-gateway project, made through the HTTP API of
// the REAL IAM (SMA-1159), as an operator does it (RUNBOOK-tool-policies.md § 1,
// RUNBOOK-model-credentials.md). The platform administrator is the bootstrap identity. Each grant is
// made before the first use of the token that needs it, because IAM keeps a decision for some time.
import type { FakeIdp, FakeUser } from '@paigasus/console-core/testing';

const ROOT_PRN = 'prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000';

export const PEOPLE = {
  platform: { subject: 'platform-admin', email: 'platform@example.test' },
  ada: { subject: 'ada', email: 'ada@example.test' },
  bob: { subject: 'bob', email: 'bob@example.test' },
  carol: { subject: 'carol', email: 'carol@example.test' },
} as const satisfies Record<string, FakeUser>;

/** The models of organization A. USD per one million tokens; `null`: no price. */
export const MODELS = {
  cheap: { name: 'cheap-model', price: '1' },
  expensive: { name: 'expensive-model', price: '100000' },
  unpriced: { name: 'unpriced-model', price: null },
  serviceOnly: { name: 'service-account-model', price: '1' },
} as const;

export type Person = { readonly prn: string; readonly token: string };

export type Seed = {
  readonly orgA: { readonly id: string; readonly prn: string };
  readonly orgB: { readonly id: string; readonly prn: string };
  readonly team: { readonly id: string; readonly prn: string };
  readonly platform: Person;
  readonly ada: Person;
  readonly bob: Person;
  readonly carol: Person;
  /** The API key of a service account of organization A. */
  readonly serviceAccountToken: string;
  /** The API key that the gateway uses for its own calls to IAM. */
  readonly gatewayToken: string;
};

const uuidOf = (prn: string): string => prn.slice(prn.lastIndexOf('/') + 1);

export async function seedIam(httpUrl: string, idp: FakeIdp): Promise<Seed> {
  const call = async <T>(token: string, method: string, path: string, body?: unknown): Promise<T> => {
    const response = await fetch(`${httpUrl}${path}`, {
      method,
      headers: { authorization: `Bearer ${token}`, ...(body !== undefined && { 'content-type': 'application/json' }) },
      ...(body !== undefined && { body: JSON.stringify(body) }),
      signal: AbortSignal.timeout(15_000),
    });
    // The answer of IAM holds no credential in an error, and this is a test IAM.
    if (!response.ok) throw new Error(`${method} ${path} answered ${String(response.status)}: ${await response.text()}`);
    return (await response.json()) as T;
  };

  /** The first call of a person makes the principal. */
  const person = async (user: FakeUser): Promise<Person> => {
    const token = await idp.accessTokenFor(user);
    const me = await call<{ principal_prn: string }>(token, 'POST', '/v1/authn/whoami');
    return { prn: me.principal_prn, token };
  };
  const platform = await person(PEOPLE.platform);
  const admin = <T>(method: string, path: string, body?: unknown): Promise<T> => call<T>(platform.token, method, path, body);
  const grant = (principalPrn: string, roleKey: string, scopePrn: string): Promise<unknown> =>
    admin('POST', '/v1/authz/role-grants', { principal_prn: principalPrn, role_key: roleKey, scope_prn: scopePrn });

  const organization = async (slug: string, name: string): Promise<{ id: string; prn: string }> => {
    const made = await admin<{ organization: { prn: string } }>('POST', '/v1/organizations', { slug, name });
    return { prn: made.organization.prn, id: uuidOf(made.organization.prn) };
  };
  const serviceAccount = async (ownerPrn: string, name: string): Promise<{ prn: string; token: () => Promise<string> }> => {
    const made = await admin<{ prn: string }>('POST', '/v1/service-accounts', { owner_prn: ownerPrn, name });
    return { prn: made.prn, token: async () => (await admin<{ token: string }>('POST', `/v1/service-accounts/${uuidOf(made.prn)}/api-keys`, { scope_prn: ownerPrn })).token };
  };

  const platformOrg = await organization('paigasus-platform', 'Paigasus Platform');
  const orgA = await organization('acme', 'Acme Corp');
  const orgB = await organization('globex', 'Globex');
  const madeTeam = await admin<{ prn: string }>('POST', `/v1/organizations/${orgA.id}/teams`, { slug: 'platform', name: 'Platform Team' });
  const team = { prn: madeTeam.prn, id: uuidOf(madeTeam.prn) };

  const [ada, bob, carol] = [await person(PEOPLE.ada), await person(PEOPLE.bob), await person(PEOPLE.carol)];
  await grant(ada.prn, 'org_admin', orgA.prn);
  await grant(ada.prn, 'gateway_user', orgA.prn);
  await admin('POST', '/v1/memberships', { principal_prn: bob.prn, node_prn: orgA.prn });
  await admin('POST', '/v1/memberships', { principal_prn: bob.prn, node_prn: team.prn });
  // A membership alone gives no right. An accepted invitation gives `org_member`.
  await grant(bob.prn, 'org_member', orgA.prn);
  await grant(bob.prn, 'team_member', team.prn);
  await grant(bob.prn, 'gateway_user', orgA.prn);
  await grant(carol.prn, 'org_admin', orgB.prn);

  const gatewayAccount = await serviceAccount(platformOrg.prn, 'paigasus-gateway');
  const gatewayToken = await gatewayAccount.token();
  await grant(gatewayAccount.prn, 'tool_policy_reader', ROOT_PRN);
  const bot = await serviceAccount(orgA.prn, 'ci-bot');
  await grant(bot.prn, 'gateway_user', orgA.prn);
  const serviceAccountToken = await bot.token();

  // One vendor key, with no base URL: the gateway then calls its `upstream.openai.base_url`.
  const credential = await admin<{ id?: string; credential?: { id: string } }>('PUT', `/v1/organizations/${orgA.id}/model-credentials/openai-main`, {
    provider: 'openai',
    state: 'active',
    secret: 'e2e-vendor-key-for-usage',
  });
  const credentialId = credential.credential?.id ?? credential.id;
  if (credentialId === undefined) throw new Error('IAM returned no credential id');
  for (const model of Object.values(MODELS)) {
    await admin('PUT', `/v1/organizations/${orgA.id}/models/${model.name}`, {
      credential_id: credentialId,
      vendor_model: model.name,
      state: 'active',
      max_output_tokens: 4_096,
      context_window_tokens: 128_000,
      ...(model.price !== null && { prices: { input: model.price, output: model.price } }),
    });
  }

  return { orgA, orgB, team, platform, ada, bob, carol, serviceAccountToken, gatewayToken };
}

export type AuditEntry = { readonly action: string; readonly resource_prn: string | null; readonly outcome: string };

/** The denial records of one actor, newest first. Only the platform administrator can read them. */
export async function denialsOf(httpUrl: string, platformToken: string, actorPrn: string): Promise<readonly AuditEntry[]> {
  const query = new URLSearchParams({ actor: actorPrn, outcome: 'denied', limit: '200' });
  const response = await fetch(`${httpUrl}/v1/audit?${query.toString()}`, { headers: { authorization: `Bearer ${platformToken}` }, signal: AbortSignal.timeout(15_000) });
  if (!response.ok) throw new Error(`GET /v1/audit answered ${String(response.status)}: ${await response.text()}`);
  return ((await response.json()) as { entries: AuditEntry[] }).entries;
}
