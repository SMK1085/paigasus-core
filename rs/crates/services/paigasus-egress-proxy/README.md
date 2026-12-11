# paigasus-egress-proxy

The egress-proxy sidecar. It runs next to the agent host in the same pod. It holds the keys of the
credential vault. The agent host never holds a key.

## PR 1 scope

PR 1 of this feature gives the vault. The sidecar does these tasks:

- It reads the key files and checks the key id.
- It waits until the migration `m0012_create_credential` is applied.
- It serves the control socket. The agent host sends a secret there and gets a sealed blob back.
- It serves `/healthz`, `/readyz` and `/metrics` on `http_addr`.

The sidecar does not proxy a request yet. PR 2 adds the proxy and its egress keys
(`allow_domains`, `allowed_ports`, `allow_private_cidrs`, `deny_cidrs`, `strip_headers`,
`max_runs`, `max_connections_per_run`). Until then, an unknown key stops the start.

The sidecar uses `aws-lc-rs` for its crypto. It is the one crypto provider of the workspace
(ADR-0029). PR 1 builds no TLS client, so no code installs a rustls provider.

## Configuration

See `egress-proxy.toml.example`. Figment reads the defaults, then the file, then the environment.
The environment prefix is `EGRESS_PROXY_`. Use `__` between nested keys, for example
`EGRESS_PROXY_VAULT__PRIMARY_KEY_ID`.

**Kubernetes service links.** The sidecar refuses a key that it does not know. Kubernetes injects
the variables `EGRESS_PROXY_SERVICE_HOST`, `EGRESS_PROXY_PORT` and others into a pod when a Service
named `egress-proxy` exists in the same namespace. The sidecar then does not start. Give that Service
another name, or set `enableServiceLinks: false` in the pod spec.

| Key | Meaning |
|---|---|
| `database_url` | Required. The agent-host database. Prefer the environment for a URL with a password. |
| `http_addr` | The address of the health and metrics server. |
| `log_level` | The log level. |
| `worker_uid` | The uid of the agent-host worker. Default 65532. |
| `control_socket` | Required, absolute. The control socket, mode 0660. The sidecar and the worker need distinct uids and one shared group. Give the socket that group, and let the parent directory allow the worker to traverse it (mode 0750 with that group). |
| `runs_dir` | Required, absolute. `control_socket` must not be inside it. |
| `vault.key_files` | Required, at least one key file. |
| `vault.primary_key_id` | Required. The key id that new seals use. |

## The uid rules

- The sidecar refuses to start as uid 0.
- The sidecar refuses to start as `worker_uid`.
- The sidecar refuses to start when `HOSTNAME` is empty or not set.
- Only `worker_uid` may connect to the control socket.
- On Linux, the sidecar sets `PR_SET_DUMPABLE` to 0 and `RLIMIT_CORE` to 0. An ordinary process of the same uid cannot read
  its memory, and it writes no core file. This blocks ordinary access by a process of the same uid. It does not stop a
  process of the same uid that has `CAP_SYS_PTRACE` in the user namespace of the sidecar. Other security controls can
  also limit that access.

## The keys

A key file holds exactly 32 raw bytes. Make a key:

```sh
(umask 077 && set -o noclobber && head -c 32 /dev/urandom > kek.bin)
```

Own the key file by the sidecar user alone, with mode 0600, and mount it into the sidecar container
only. The command fails when `kek.bin` already exists, so it never replaces a key that seals use.
Do not rely on `umask 077` alone. A default ACL on the parent directory can override it. Make the key in a
directory without a default ACL (`getfacl -d <dir>` shows none). Before the sidecar uses the file, confirm that
its mode is 600 (`stat -c %a kek.bin` on Linux). Use a new file name for each new key.

The key id is the first 8 bytes of the SHA-256 of the key, in hex (16 characters). Get it:

```sh
sha256sum kek.bin | cut -c1-16
```

Put the id in `vault.primary_key_id`. The sidecar reads its key ring only at startup, so each
step of a rotation needs a restart of every sidecar:

1. Add the path of the new key file to `vault.key_files` in every sidecar configuration, then
   restart the sidecars. The old key stays the primary.
2. Change `vault.primary_key_id` to the new key and restart them. Confirm that every sidecar runs
   with the new primary.
3. Keep the old key file until no seal uses it. A credential write that is in flight can still
   persist a seal made with the old key after you check. So first make sure that every agent host
   seals with the new primary key (restart them and wait until their in-flight credential writes
   finish). Then check that no stored seal uses the old key. Only then remove the old key file and
   restart the sidecars again. If you remove the old key too early, a credential that carries the old
   key id stays unreadable. To recover, restore a backup of the old key file, add its path to
   `vault.key_files` again, and restart the sidecars. If no usable backup exists, replace the
   secret of the credential.

## Control frames

A control frame is a 4-byte big-endian length, then JSON. The maximum is 1 MiB (1 048 576 bytes).
