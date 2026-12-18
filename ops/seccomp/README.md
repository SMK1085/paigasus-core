# Seccomp profile of the agent host (SMA-925)

`agent-host-sandbox.json` is the seccomp profile for the agent-host container when the Bash tool
sandbox is on (`[sandbox]` is set). JSON has no comment form. This file holds the notes that
a header would hold.

## What the profile is

- The base is the moby default profile at the tag `docker-v29.10.2`. The file in that tag is
  `vendor/github.com/moby/profiles/seccomp/default.json`. The newest `v28.x` tag
  of moby does not have the file at the old path.
- The profile adds seven unconditional `SCMP_ACT_ALLOW` entries at the end of `syscalls`. The
  moby default allows each of them only with `CAP_SYS_ADMIN`, or does not list it.
- The file adds no capability. The container keeps the default capability set, and it has no
  `--cap-add`. The kernel still checks the capability inside the new user namespace.
- The list comes from the init source of Helikon 0.14.0, crate `paigasus-helikon-tools` 0.6.0,
  path `src/exec/ns/`. Each entry has a `comment` field with the call site.

| Syscall | Call site (in `src/exec/ns/`) |
|---|---|
| `unshare` | `init/stage1.rs:135` |
| `mount` | `init/mounts.rs:352` |
| `umount2` | `init/mounts.rs:317` |
| `pivot_root` | `init/mounts.rs:312` |
| `mount_setattr` | `init/mounts.rs:379` |
| `sethostname` | `init/stage2.rs:89` |
| `clone` (unconditional, no argument filter) | `init/checks.rs:232` |

Why each widening is acceptable. All seven entries are unconditional. The `clone` entry has no
argument filter, so with `unshare` it allows every namespace flag, `CLONE_NEWCGROUP` and
`CLONE_NEWTIME` included. This is acceptable for these reasons:

- The kernel checks the capability inside the new user namespace. A call that makes a new
  namespace gives no capability in the host namespaces.
- The container keeps the default capability set, so the entries add no capability.
- Landlock and the Helikon seccomp filter still apply inside the sandbox. A sandboxed command
  cannot use these calls to leave the sandbox.

The moby default already allows these calls that the init uses: `landlock_create_ruleset`,
`landlock_add_rule`, `landlock_restrict_self`, `pidfd_open`, `close_range`, `capset`, `prctl`,
`openat2`, `symlinkat`, `fchdir` and `setgroups`. The profile does not list them again.
`clone3` stays refused with `ENOSYS`, as the Helikon check `check_clone3_enosys` expects.

## How to update the profile

Update it on each bump of Helikon or of the moby tag.

1. Read the init source of the new Helikon version: `init/{stage1,stage2,mounts,harden,checks}.rs`,
   `mod.rs` and `syscalls.rs`. List each syscall that the init calls.
2. Download `default.json` of the new moby tag with
   `gh api 'repos/moby/moby/contents/<path>?ref=<tag>'`.
3. For each syscall of step 1, check whether the moby default allows it without `CAP_SYS_ADMIN`.
   Add one entry with no `includes.caps` for each syscall that it does not allow.
4. Set the `comment` of each added entry to `SMA-925: Helikon <version> <file>:<line>`.
5. Change the moby tag, the Helikon version and the table in this file.
6. Run `ci/images/run.sh smoke agent-host-sandbox`. Row 1 must show the gauge at 1.

## How to install the profile with the Security Profiles Operator

The file uses the Docker profile format. Docker reads it as it is, and the image smoke test
(`ci/images/run.sh`) uses it that way. The Docker format has keys that other formats do not have:

- `archMap`. The `SeccompProfile` object of the operator and the OCI runtime format use
  `architectures`.
- `includes` and `excludes` on a rule. Docker applies such a rule only if the container has (or
  does not have) the named capability, or runs on the named architecture. 22 rules of the file
  have `includes` and 3 rules have `excludes`.

The `SeccompProfile` object does not accept `includes` or `excludes`. Strict validation refuses
the object. If the API removes the keys, each conditional rule applies to every container. Rules
that the moby default gives only to `CAP_SYS_ADMIN` then apply to the agent host too, and the
policy becomes wider. **Do not copy the `syscalls` key as it is.** Resolve it first, once for
each architecture. The steps below resolve the profile for one architecture. If the agent host
runs on nodes of more than one architecture, make one `SeccompProfile` for each architecture.
Then use a node selector on `kubernetes.io/arch` so that each pod gets the profile of its node.

1. Remove each rule whose `includes.caps` names a capability that the container does not have.
   The agent-host container has the default capability set and no `CAP_SYS_ADMIN`.
2. Remove each rule whose `includes.arches` does not name the architecture of the nodes. Use the
   Docker name, not the `uname -m` name: `amd64` for `x86_64`, and `arm64` for `aarch64`.
3. Remove each rule whose `excludes.caps` names a capability that the container has, or whose
   `excludes.arches` names the architecture of the nodes.
4. Delete the `includes`, `excludes` and `comment` keys from the rules that stay.
5. Replace `archMap` with `architectures`: the `architecture` of the node and its
   `subArchitectures`, from the `archMap` entry.

Then check the result:

- The `clone3` rule with `SCMP_ACT_ERRNO` and `errnoRet` 38 (`ENOSYS`) is still there. Helikon
  expects `ENOSYS` from `clone3`.
- No rule that step 1 removed is in the result.
- After the rollout, the gauge `agent_host_sandbox_available` is 1. The boot probe runs the
  sandbox setup under the profile, so a refused call shows as 0.

The same rules apply if you copy the file to the nodes for a runtime that reads the OCI format.

1. Make a `SeccompProfile` object with the resolved keys in `spec`.

   ```yaml
   apiVersion: security-profiles-operator.x-k8s.io/v1beta1
   kind: SeccompProfile
   metadata:
     name: agent-host-sandbox
     namespace: paigasus
   spec:
     defaultAction: SCMP_ACT_ERRNO
     # architectures and syscalls: the resolved result of the steps above.
   ```

2. Wait until the operator writes the profile on the nodes. The status of the object says when.
3. Set the profile on the agent-host container:

   ```yaml
   securityContext:
     seccompProfile:
       type: Localhost
       localhostProfile: operator/paigasus/agent-host-sandbox.json
   ```

   The path is relative to the `seccomp` directory of the kubelet. Read the real path from the
   status of the `SeccompProfile` object.
4. Set the AppArmor profile to `Unconfined` for this container. The default profile of the
   container runtime refuses `mount`. See section 7 of `docs/ops/RUNBOOK-agent-host.md`.
