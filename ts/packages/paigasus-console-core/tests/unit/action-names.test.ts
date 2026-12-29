// SPDX-License-Identifier: Apache-2.0
//
// IAM_ACTIONS against the action catalog of IAM (SMA-630 spec § 5.1). mayI() FAILS OPEN: IAM
// answers a misspelt action name with `invalid-action`, mayI() then answers true, and the control
// always shows. No page test can see that. This test holds every name to the wire names in the
// Rust catalog, which it reads as TEXT from the `as_wire` match arms.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { IAM_ACTIONS } from '../../src/authorize';

// tests/unit -> tests -> paigasus-console-core -> packages -> ts -> repo root: five `../`, the same
// depth as tests/unit/prn-tenancy.test.ts.
const REPO_ROOT = new URL('../../../../../', import.meta.url);
const ACTION_RS = 'rs/crates/libs/paigasus-iam-core/src/authz/action.rs';

/** The wire names of `Action::as_wire`: each arm reads `Action::Name => "Name",`. */
function wireNames(source: string): Set<string> {
  const names = new Set<string>();
  for (const match of source.matchAll(/Action::\w+ => "([A-Za-z]+)",/g)) {
    if (match[1] !== undefined) names.add(match[1]);
  }
  return names;
}

const LIFECYCLE = ['RenameOrganization', 'ArchiveOrganization', 'RestoreOrganization', 'RenameTeam', 'ArchiveTeam', 'RestoreTeam', 'RenameProject', 'ArchiveProject', 'RestoreProject'];

// SMA-636 spec § 4.5, SMA-676. mayI() asks about the CURRENT user only. InvokeModel is asked about a
// service account through modelCallState, so it stays out. ListRoleGrants joined with SMA-931: the
// members pages ask it. RevokeRole joins for the "Model access for people" section (SMA-676 D14).
const SERVICE_ACCOUNT = ['CreateServiceAccount', 'ArchiveServiceAccount', 'IssueApiKey', 'RevokeApiKey', 'GrantRole', 'RevokeRole'];

describe('IAM_ACTIONS against the Rust action catalog', () => {
  const wire = wireNames(readFileSync(fileURLToPath(new URL(ACTION_RS, REPO_ROOT)), 'utf8'));

  // Without this floor, a changed arm format gives an empty set, and the cases below fail for the
  // wrong reason.
  it('reads a non-trivial catalog', () => {
    expect(wire.size).toBeGreaterThanOrEqual(40);
    expect(wire.has('CreateTeam')).toBe(true);
  });

  it.each([...IAM_ACTIONS])('%s is a wire name that IAM accepts', (action) => {
    expect(wire.has(action)).toBe(true);
  });

  it('holds the two tool grant names', () => {
    expect(IAM_ACTIONS).toEqual(expect.arrayContaining(['ManageToolGrants', 'ReadToolGrants']));
  });

  it('holds the nine lifecycle names, and no name twice', () => {
    expect(IAM_ACTIONS).toEqual(expect.arrayContaining(LIFECYCLE));
    expect(new Set(IAM_ACTIONS).size).toBe(IAM_ACTIONS.length);
  });

  // SMA-1001. The agents console asks it for Create agent and Bind inbox.
  it('holds ManageAgents', () => {
    expect([...IAM_ACTIONS]).toContain('ManageAgents');
  });

  // SMA-1041. The agents console asks it for the controls of an external agent.
  it('holds ManageExternalAgents', () => {
    expect([...IAM_ACTIONS]).toContain('ManageExternalAgents');
  });

  // SMA-1019. The Models page of the gateway console asks them.
  it('holds the three model names', () => {
    expect(IAM_ACTIONS).toEqual(expect.arrayContaining(['ReadModels', 'ManageModels', 'ManageModelGrants']));
  });

  it('wireNames refuses a misspelt name', () => {
    expect(wire.has('RenameTeams')).toBe(false);
    expect(wire.has('renameTeam')).toBe(false);
  });

  it('holds the gateway-settings names and the members names, and not InvokeModel', () => {
    expect(IAM_ACTIONS).toEqual(expect.arrayContaining(SERVICE_ACCOUNT));
    expect([...IAM_ACTIONS]).toContain('ListMemberships');
    expect([...IAM_ACTIONS]).toContain('ListRoleGrants');
    expect([...IAM_ACTIONS]).toContain('ListTeams');
    expect([...IAM_ACTIONS]).toContain('ListProjects');
    expect([...IAM_ACTIONS]).not.toContain('InvokeModel');
  });

  // SMA-629 spec § 5.3 and SMA-661 spec § 8. The IAM console's layout asks ListOutboxDeadLetters at
  // Root to show the Dead letters entry, and the dead-letters page asks ReplayOutboxDeadLetter at
  // Root to show the bulk-replay form and the row Replay buttons (bulk replay has no Cedar action of
  // its own). Discard has no mayI caller: it is a separate Cedar action, and IAM decides each
  // discard anyway.
  it('holds ListOutboxDeadLetters and ReplayOutboxDeadLetter, and not DiscardOutboxDeadLetter', () => {
    expect([...IAM_ACTIONS]).toContain('ListOutboxDeadLetters');
    expect([...IAM_ACTIONS]).toContain('ReplayOutboxDeadLetter');
    expect([...IAM_ACTIONS]).not.toContain('DiscardOutboxDeadLetter');
  });
});
