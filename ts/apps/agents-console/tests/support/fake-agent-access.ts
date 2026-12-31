// SPDX-License-Identifier: Apache-2.0
//
// The IAM side of the access card (SMA-1073): the grants of `agent_user`, the people of one organization and
// its service accounts. The integration tests and the e2e world share it.
//
// THE RULES OF IAM THAT IT KNOWS. An exact match of the scope. A grant that exists comes back with no change.
// With `enabled: false`, a grant at an agent is refused after the check of the right, also when it exists,
// and a revoke works. An unknown principal and an unknown grant id are `not-found`. A search needs a scope and
// finds only people of the organization.
//
// It imports NO `server-only` module, because Playwright loads it.
import { Code, ConnectError } from '@connectrpc/connect';
import { denial, iamError, type FakeIamHandlers } from '@paigasus/console-core/testing';
import { PrincipalKind } from '@paigasus/sdk/iam/types';

export type FakePerson = { readonly prn: string; readonly email: string; readonly displayName: string };
export type FakeAccount = { readonly prn: string; readonly ownerPrn: string; readonly name: string; readonly status: string };
export type FakeGrant = { readonly id: string; readonly principalPrn: string; readonly scopePrn: string; readonly roleKey: string };

export type FakeAgentAccessOptions = {
  readonly orgPrn: string;
  /** The people of the organization. */
  readonly people?: readonly FakePerson[];
  readonly accounts?: readonly FakeAccount[];
  readonly grants?: readonly FakeGrant[];
  /** The IAM setting `authz.agent_grants_enabled`. The default here is true. */
  readonly enabled?: boolean;
  /** The caller has the right to grant and to revoke. The default is true. */
  readonly mayWrite?: boolean;
  /** The caller has the right to list the grants. The default is true. */
  readonly mayList?: boolean;
  /** IAM does this write, and then the answer is lost. */
  readonly loseAnswer?: 'grant' | 'revoke';
};

type AccessMethod = 'authz.listRoleGrants' | 'authz.grantRole' | 'authz.revokeRole' | 'authz.isAuthorized' | 'users.searchUsers' | 'users.batchGetUsers' | 'serviceAccounts.listServiceAccounts';

export type FakeAgentAccess = {
  readonly handlers: Pick<FakeIamHandlers, AccessMethod>;
  /** The grants now. */
  readonly grants: () => readonly FakeGrant[];
  /** Another admin removes each grant of this principal at this scope. */
  readonly drop: (principalPrn: string, scopePrn: string) => void;
};

const PAGE = 50;
const grantId = (index: number): string => `0190a1f7-0000-7000-8000-${String(index).padStart(12, '0')}`;
const lost = (): Error => new ConnectError('IAM-MESSAGE-4711', Code.Unavailable);

export function createFakeAgentAccess(options: FakeAgentAccessOptions): FakeAgentAccess {
  const { orgPrn, people = [], accounts = [], enabled = true, mayWrite = true, mayList = true } = options;
  let grants: FakeGrant[] = [...(options.grants ?? [])];
  let created = 0;
  const isAccount = (prn: string): boolean => accounts.some((account) => account.prn === prn);
  const summary = (person: FakePerson) => ({ ...person, status: 'active' });

  return {
    grants: () => grants,
    drop: (principalPrn, scopePrn) => {
      grants = grants.filter((grant) => grant.principalPrn !== principalPrn || grant.scopePrn !== scopePrn);
    },
    handlers: {
      'authz.isAuthorized': (req) => ({ allowed: mayWrite || (req.action !== 'GrantRole' && req.action !== 'RevokeRole') }),
      'authz.listRoleGrants': (req) => {
        // IAM permits each caller to list the own grants. No test here needs more than the refusal.
        if (!mayList && req.scopePrn !== '') throw denial();
        const found = grants.filter(
          (grant) =>
            (req.principalPrn === '' || grant.principalPrn === req.principalPrn) &&
            (req.scopePrn === '' || grant.scopePrn === req.scopePrn) &&
            (req.roleKey === '' || grant.roleKey === req.roleKey) &&
            (req.principalKind === PrincipalKind.UNSPECIFIED || isAccount(grant.principalPrn) === (req.principalKind === PrincipalKind.SERVICE_ACCOUNT)),
        );
        const start = Number(req.offset);
        return { grants: found.slice(start, start + (req.limit === 0 ? PAGE : req.limit)) };
      },
      'authz.grantRole': (req) => {
        if (!mayWrite) throw denial();
        if (!enabled && req.scopePrn !== orgPrn) throw iamError(Code.FailedPrecondition, 'agent-grants-disabled', 'IAM-MESSAGE-4711');
        if (!isAccount(req.principalPrn) && !people.some((person) => person.prn === req.principalPrn)) throw denial({ code: Code.NotFound, reason: 'not-found' });
        let grant = grants.find((entry) => entry.principalPrn === req.principalPrn && entry.scopePrn === req.scopePrn && entry.roleKey === req.roleKey);
        if (grant === undefined) {
          created += 1;
          grant = { id: grantId(9000 + created), principalPrn: req.principalPrn, scopePrn: req.scopePrn, roleKey: req.roleKey };
          grants = [...grants, grant];
        }
        if (options.loseAnswer === 'grant') throw lost();
        return { grant };
      },
      'authz.revokeRole': (req) => {
        if (!grants.some((grant) => grant.id === req.id)) throw denial({ code: Code.NotFound, reason: 'not-found' });
        if (!mayWrite) throw denial();
        grants = grants.filter((grant) => grant.id !== req.id);
        if (options.loseAnswer === 'revoke') throw lost();
        return {};
      },
      'users.searchUsers': (req) => {
        if (req.scopePrn !== orgPrn) throw denial();
        const text = req.query.toLowerCase();
        return {
          users: people
            .filter((person) => `${person.displayName}\n${person.email}`.toLowerCase().includes(text))
            .slice(0, req.limit)
            .map(summary),
        };
      },
      'users.batchGetUsers': (req) => {
        if (req.scopePrn !== orgPrn) throw denial();
        return { users: people.filter((person) => req.principalPrns.includes(person.prn)).map(summary) };
      },
      'serviceAccounts.listServiceAccounts': (req) => ({
        serviceAccounts: accounts.filter((account) => account.ownerPrn === req.ownerPrn).slice(Number(req.offset), Number(req.offset) + req.limit),
      }),
    },
  };
}

export const agentUser = (index: number, principalPrn: string, scopePrn: string): FakeGrant => ({ id: grantId(index), principalPrn, scopePrn, roleKey: 'agent_user' });
