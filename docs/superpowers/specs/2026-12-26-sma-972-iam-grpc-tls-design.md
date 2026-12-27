# SMA-972: IAM serves gRPC over TLS, with support in the Helm chart

- **Issue:** SMA-972, "IAM: serve gRPC over TLS, with support in the Helm chart"
- **Date:** 2026-12-26
- **Status:** approved by Sven on 2026-12-26. One change after the approval: phase B and phase C (§ 9)
- **ADR:** ADR-0033
- **Follows:** SMA-799 (agents zone), SMA-911 (agent host in the chart), SMA-571 (bind first),
  SMA-912 / ADR-0029 (the one rustls provider)

Labels in this document: **[Sven]** is a decision by Sven. **[Call]** is a decision by the author,
open to correction. **[Read]** is a fact read in the source on 2026-12-26. **[Assumed]** is not
checked yet; the plan must check it before it builds on it.

## 1. Problem and intent

IAM serves gRPC as plain text only. The agent host accepts a plain-text IAM address only on a
loopback host, because the link carries raw credentials. So the agent host of the chart cannot use
the IAM of the same chart, and the agents console cannot work without a TLS proxy that the operator
adds. Such a proxy is only a temporary solution. The gateway has the same rule only for its mode
`loopback_insecure`. In the mode `tls` it also accepts a remote `http://` address, and the link is then
plain text. That is an older gap, SMA-1036.

An operator must be able to turn on TLS for the IAM gRPC listener with chart values. The agent host
then connects with no extra component.

## 2. Goals, non-goals, anti-goals

**Goals**

- G1. IAM serves gRPC over TLS when a certificate and a key are configured.
- G2. IAM uses a renewed certificate with no restart and no operator action.
- G3. The chart turns TLS on for IAM and for every console together, from one values block.
- G4. The agent host of the chart connects to the IAM of the chart over TLS.
- G5. The kind job proves G3 and G4, and it proves the rollback to plain text.

**Non-goals**

- Mutual TLS **[Sven, by no objection]**. Every caller already authenticates with a token.
- TLS for the IAM HTTP port, and TLS for the gRPC port of the agent host.
- A gateway backend that the chart deploys.
- A host name override for the certificate check. The certificate must name the IAM Service (§ 6.5).
- Automatic edits of `agentHost.configToml`. The operator owns that text.

**Anti-goals**

- An installation that does not set the new values changes in any rendered byte.
- Key material in a log line, an error, a ConfigMap or a console pod.
- A bad renewal stops a running IAM.

## 3. Approaches

**Listener [Sven].** One listener: `grpc_addr` serves TLS when a certificate is configured, else
plain text. The other option was a second listener next to the plain-text one. It makes a step by
step migration possible, but it keeps a plain-text port open and adds a port and a setting. The
result of the choice: turning TLS on is one cut-over (§ 8).

**Certificate handling [Sven].** IAM does the handshake itself, with a certificate that it can
reload. Two options were not chosen:

- The TLS of tonic with a restart for each renewal. `ServerTlsConfig` takes one fixed identity
  **[Read]**. A missed restart lets the certificate expire, and then every client loses IAM.
- A TLS sidecar in the IAM pod. That is the same proxy inside the chart.

## 4. IAM configuration

A new optional section:

```toml
[grpc_tls]
cert_path = "/etc/paigasus/iam-grpc-tls/tls.crt"   # PEM, the leaf first, then the intermediates
key_path  = "/etc/paigasus/iam-grpc-tls/tls.key"   # PEM: PKCS#8, PKCS#1 or SEC1
```

The environment names are `IAM_GRPC_TLS__CERT_PATH` and `IAM_GRPC_TLS__KEY_PATH`.

- The section is absent: plain text, as today.
- The section is present: both keys are required, and an unknown key is an error
  (`deny_unknown_fields`). So a misspelt key or an empty section stops IAM. It never means plain text
  in silence, because this link carries raw credentials.
- A path that is empty or not absolute: `validate` refuses it, as for
  `model_credentials.recipient_public_key_file`.
- There is no key for the reload interval. It is a constant, 60 s **[Call]**. Tests give another
  value to the constructor.

IAM loads the certificate at boot after `validate` and before it connects to the database. A failure
stops the process with one error. The failure classes are: a file cannot be read, no certificate in
the certificate file, no private key in the key file, the PEM or the key is not valid, a certificate of
the chain cannot be parsed, and the key does not match the certificate.

**An expired certificate at boot does not stop IAM [Call].** IAM writes an error line and starts.
Every client refuses the certificate anyway, and a refusal to boot would also take down the HTTP API.

**No key material in an error.** The `Display` text of the PEM error in `rustls-pki-types` 1.16.0
contains the bytes of the bad line **[Read]**. A damaged key file would therefore put key bytes into
the log. IAM maps each failure to its own error type. That type holds the path and the failure class.
It never holds, prints or chains the source error of a PEM or key parse. An I/O error keeps its
`ErrorKind`.

`iam healthcheck` uses the HTTP port and does not change. The Kubernetes probes use HTTP and do not
change **[Read]**.

## 5. The TLS listener in IAM

A new module `adapters/grpc/tls.rs`. It has two parts.

**`ReloadingCertificate`** implements the `ResolvesServerCert` trait of rustls. It holds the current
`CertifiedKey` behind a lock or an atomic pointer.

- It reads both files, builds the pair with `CertifiedKey::from_der`, and that call refuses a key
  that does not match **[Read]**.
- A task reads both files again every 60 s and compares a SHA-256 digest of each with the last good
  load. It keeps no copy of the key file. When nothing changed, nothing happens. When the new pair is
  good, new handshakes use it, and IAM writes one info line with the new expiry time.
- **A new pair is good when** the key matches the leaf, every certificate in the file parses, and the
  leaf is valid now (`notBefore <= now < notAfter`). `from_der` alone checks neither the dates nor the
  intermediates **[Read]**. The boot check is the same, but dates that are not valid only write an
  error line (§ 4).
- When the new pair is bad, IAM keeps the old pair, writes an error line and tries again at the next
  interval. A read between the two halves of an update is this case, and the next interval repairs it.
- The task polls file content. It does not use file events: the kubelet replaces a Secret mount with
  a symlink swap, and a poll sees that with no special case.
- **The task ends only on the shutdown signal.** It runs in the `servers` set, and there any task that
  ends stops IAM **[Read]**. So each read or parse error has the result "kept the old certificate". A
  load runs in `spawn_blocking`, and a panic in it counts as a failed reload too.

**The accept loop** wraps the `TcpIncoming` that `main.rs` binds today. So the socket still binds
before the migration (SMA-571), and `nodelay` stays set.

- The `ServerConfig` uses `paigasus_tls::provider()`, TLS 1.3 only, no client authentication, and
  ALPN `h2`. TLS 1.3 only is a **[Call]**: every client is rustls or Node, and rustls has TLS 1.2 in
  this workspace only through the features of another crate.
- Session resumption is off (no session storage, no tickets). A resumed session shows the client the
  certificate of the old session **[Read]**, so a renewal or a CA change would not be checked.
- Handshakes run in parallel, so one slow client does not block the others. A handshake has a limit
  of 5 s. At most 512 handshakes run at one time. At the limit IAM closes the **oldest** unfinished
  handshake and accepts the new one **[Call]**. A real handshake takes milliseconds, so silent sockets
  cannot keep real clients out by filling the limit.
- A failed handshake closes that connection only. It writes a debug line and increments a counter.
- An accept error of the socket has the same result as today.
- The shutdown stops the loop and drops the handshakes that are not finished. Connections that are
  open drain as today.

An open connection keeps the certificate of its handshake. A renewal does not close it.

`main.rs` selects the incoming stream: plain text or TLS. Both use the same
`tonic::transport::Server`, the same layers and the same routes. The boot line "listeners bound" gets
the field `grpc_tls` with `true` or `false`.

**Dependencies.** `rustls` and `tokio-rustls` become normal dependencies of `paigasus-iam`. tonic gets
the feature `tls-connect-info`, which gives `Connected` for a TLS stream. `x509-parser` reads the
expiry time. It is already in `Cargo.lock` through `rcgen` **[Read]**.

**Metrics.** Three families, in `names.rs`, described at boot, and primed only when TLS is on:

| Name | Type | Meaning |
|---|---|---|
| `iam_grpc_tls_certificate_expiry_timestamp_seconds` | gauge | `notAfter` of the leaf that new handshakes get |
| `iam_grpc_tls_reload_failures_total` | counter | Reload attempts that kept the old certificate |
| `iam_grpc_tls_handshake_failures_total` | counter | Handshakes that did not complete, by `reason`: `failed`, `timeout`, `evicted` |

**Alerts** in `iam.rules.yml`, each with a runbook entry and a rule test:

- `IamGrpcCertificateReloadFailing`: `increase(iam_grpc_tls_reload_failures_total[3m]) > 0` with
  `for: 15m`. A rule test shows that one isolated failure does not fire it.
- `IamGrpcCertificateExpiringSoon`: less than 24 h to the expiry. The threshold is low on purpose, so
  a short-lived certificate does not fire it all the time. The runbook states this limit.

The chart ships no IAM rules and no IAM ServiceMonitor today **[Read]**. The runbook says that a chart
operator must load these rules by hand. Shipping them is not in scope.

## 6. The chart

### 6.1 Values

```yaml
zones:
  iam:
    backend:
      grpcTls:
        existingSecret: ""        # keys tls.crt and tls.key. Empty: plain text, as today.
        caBundle:                 # only when a private CA signed the certificate
          existingConfigMap: ""   # one of the two, not both
          existingSecret: ""      # may be the same Secret as above: cert-manager writes ca.crt there
          key: ca.crt
          version: ""             # change it after the CA changes, so the clients restart
```

`caBundle.existingSecret` exists because cert-manager writes `ca.crt` into the certificate Secret and
makes no ConfigMap **[Call]**. The chart mounts only the one named key, so a console pod never gets
the private key. The chart counts a nil `grpcTls` or `caBundle` as not set, so `--reuse-values` from an
older release renders plain text.

**The form with the same Secret is only for a CA that does not change.** cert-manager owns that
`ca.crt` and replaces it together with the leaf. IAM then serves the new leaf, and the clients still
trust only the old CA until they restart. An operator who rotates the CA must use a separate ConfigMap
or Secret (§ 8). `values.yaml` and the runbook say this.

### 6.2 What the chart renders when `existingSecret` is set

- **IAM pod.** The Secret is mounted read-only at `/etc/paigasus/iam-grpc-tls`, with `items` for the
  two keys, `defaultMode: 0440`, and `fsGroup: 65532` on the pod. The two `IAM_GRPC_TLS__*` entries
  name the files. The mount never uses `subPath`: the kubelet does not update a `subPath` mount, and
  the reload would then see no renewal. A missing Secret or key stops the pod at volume setup.
- **`PAIGASUS_IAM_GRPC_URL`** changes from `http://` to `https://`. The host and the port do not
  change. Every console restarts through `checksum/console-env`.
- **No restart annotation for the certificate.** IAM reloads it.

When `caBundle` names a source, the chart also mounts that one key at `/etc/paigasus/iam-grpc-ca/`:

- in every console pod, with the pod env `PAIGASUS_IAM_GRPC_CA_PATH`;
- in the agent-host pod, when `agentHost.enabled` is true. The operator writes the path into
  `configToml`.

`caBundle.version` feeds a checksum annotation on these pods. The CA is read once at start, as for
`oidc.caBundle`.

### 6.3 The agent host

The operator writes this in `agentHost.configToml`:

```toml
[iam]
grpc_addr = "https://<release>-paigasus-iam-backend:9090"
tls = { mode = "tls", ca_cert_path = "/etc/paigasus/iam-grpc-ca/ca.crt" }
```

The agent host needs no code change **[Read]**.

### 6.4 Refusals

The render fails, with a message that names the value and the fix, when:

- `grpcTls` or `caBundle` is not a map (nil counts as not set), or a value in it is not a string.
  `version` may be a number, as for `oidc.caBundle.version`;
- `caBundle` names a source and `grpcTls.existingSecret` is empty;
- `caBundle` names both sources;
- `caBundle.key` is empty while a source is set, or is `tls.key`: that would mount the private key into
  the consoles;
- `extraEnv` sets one of the two `IAM_GRPC_TLS__*` names, or `IAM_GRPC_TLS` itself, which figment reads
  as an inline table. The two full names go into `paigasus.iamReservedEnv`. The bare name needs its own
  check, because row B6 of `tests/env.sh` wants that list equal to the rendered names;
- `agentHost` is enabled, and `iam.grpc_addr` in `configToml` names the IAM Service of this chart
  with `http://`, or with `https://` while `grpcTls` is off, or with another port than
  `zones.iam.backend.grpcPort`, or with `mode = "loopback_insecure"`, or with `caBundle` set and no
  `ca_cert_path`. The comparison ignores case;
- `ca_cert_path` in `configToml` is under `/etc/paigasus/iam-grpc-ca/` and `caBundle` names no source.

The agent host refuses to boot or cannot connect in each of the last two cases. The names of the IAM
Service that the chart knows are the Service name alone and with `.<namespace>`,
`.<namespace>.svc` and `.<namespace>.svc.cluster.local`.

The agent-host rules can refuse a values file that renders today. Such a release has an agent host that does
not work **[Call]**.

### 6.5 The certificate

The certificate must have a DNS name for each address that a client uses. The consoles use the
Service name alone, normally `<release>-paigasus-iam-backend`. The chart shortens it for a long release
name, so the runbook tells the operator to read the rendered name first. It also says to add the
`.<namespace>.svc` form too, and gives a cert-manager `Certificate` example with both. A public CA
does not sign such names, so the normal case is a private CA with `caBundle`.

### 6.6 Versions

The feature needs an IAM image and console images that contain this change. An older IAM ignores the
new variables and serves plain text, and the consoles then cannot connect. The pinned tags in
`values.yaml` move in the release PR, not here. The runbook and `values.yaml` name the needed versions
as "later than" the versions of today: IAM 0.10.0, iam-console 0.11.2, gateway-console 0.7.1 and
agents-console 0.8.2.

## 7. The consoles

Node accepts one extra CA file for the process, and `oidc.caBundle` already uses it. So the IAM CA
gets its own setting **[Sven, by no objection]**.

- New optional variable `PAIGASUS_IAM_GRPC_CA_PATH`: an absolute path to a PEM file.
- The config schema of the three consoles reads and checks the file during the config parse. The
  shared part lives in `@paigasus/console-core`. A missing file, or a file with no valid certificate,
  fails the parse. The pod then stays NotReady. The log line names the variable but not the cause: the
  config package prints only an issue code for a key that it does not own **[Read]**. The runbook lists
  the causes.
- `TransportOptions` of `@paigasus/sdk` gets an optional `caCertPem` string. It goes to the
  `Http2SessionManager` constructor as the TLS option `ca`, and into `TRANSPORT_OPTION_KEYS`, so two
  trust settings never share one transport. The own-property check that guards `baseUrl` covers it too.
  The SDK refuses an empty string, which Node reads as "use the default roots", and refuses the option
  with an `http:` address. The SDK reads no file: its surface test forbids that.
- The CA **replaces** the default trust for the IAM connection, and it applies to no other
  connection. The gateway and the agent host pin their `ca_cert_path` in the same way.
- With no variable, a console trusts the default roots of Node.js and `NODE_EXTRA_CA_CERTS`, as today. So an
  operator who uses one private CA for the IdP and for IAM needs only `oidc.caBundle` for the
  consoles.

The transports to the agent host get no CA option. That link stays plain text.

## 8. Turning TLS on, rollback, and a present proxy

One listener makes this one cut-over. IAM has one replica and `maxSurge: 0`, so each restart has a
short gap today too. After the restart, a client that still uses plain text gets errors: a console pod
that is not replaced yet, and a proxy that forwards plain text to IAM. The reverse order also occurs: a
new console pod can start before the new IAM. Its `/readyz` does not check IAM, so it becomes Ready and
shows errors until IAM is up.

The runbook gives these steps:

1. Upgrade the images to the needed versions, with TLS off.
2. Make the certificate Secret. Check its DNS names, check that the key matches, and run
   `openssl verify` against the CA bundle. A wrong pair stops IAM at boot, with its HTTP API.
3. In one change: set `grpcTls`, change `[iam]` of the agent host, and change the IAM address of an
   external gateway from the proxy to the IAM Service with its `ca_cert_path`. If the gateway is a
   separate release, change it directly after IAM. Its requests fail in between.
4. Check: IAM logs `grpc_tls=true`, the consoles load, the agent host reports `agents.registry`, and
   the gateway is ready.
5. Remove the proxy after the check, not in step 3.

**Rollback:** undo step 3 as one change. The proxy still exists until step 5, so the old path works
again.

**Renewal:** the kubelet updates the mount after a delay, and IAM reads it at most 60 s later. No
action is needed. A change of the **CA** is different: every client reads the CA once. The runbook
gives the order: a bundle with the old and the new CA first, then the new certificate, then the old CA
out. This needs a CA source that the operator owns, not the certificate Secret of cert-manager. If the CA
changed without this order, the repair is a new `caBundle.version`, and a restart of an external gateway.

## 9. Tests

**IAM (Rust).** Certificates come from `rcgen`.

- Config: no section, an empty section, one key, a misspelt key, a relative path, and the environment
  names in the form that the chart writes.
- Loader: one test for each failure class. Each puts a known marker into the key file and checks that
  no `Display`, no `Debug` and no error chain contains it. This includes a key file with a damaged
  `BEGIN` line, which is the case that leaks today.
- Boot: the binary with a missing certificate file exits with an error that names the path.
- Handshake: a gRPC health call over TLS works. A plain-text client fails, and the next TLS client
  works. With the handshake limit full of silent sockets, a real client still connects.
- **Renewal (the acceptance test):** the files are in the layout of a kubelet mount, and a symlink
  swap replaces them. A new connection gets the new certificate. A connection from before the swap
  still works. Each of these keeps the old certificate, increments the failure counter and leaves IAM
  running: a key that does not match, a leaf that is expired, a leaf that is not valid yet, a damaged
  intermediate, garbage, and a deleted file. A later good swap recovers.

**SDK and consoles.** The transport passes the CA to the session manager, the CA is part of the cache
key, and a call to a local TLS server works with the right CA and fails with a wrong one. The config
shape accepts a good file and refuses a missing one, an empty one and a key file.

**Chart.** One new golden case with TLS, a CA from the same Secret, the agent host and the agents
zone. The existing golden files do not change; that is the proof for "without the new values, the
rendered chart does not change". One row for each refusal. One row that a console pod mounts no
`tls.key`. One row for `--reuse-values` from a release without the block. Each negative-control
fixture copy of a changed template is synced in the same commit. The port check of `repo:helm-render`
also checks that the scheme of `PAIGASUS_IAM_GRPC_URL` agrees with the TLS setting of IAM.

**Kind job.** Today it deploys no agent host and no agents console **[Read]**.

- `up` makes a **second** throwaway CA and an IAM leaf from it. With the CA of the IdP, the consoles
  would trust the leaf through `NODE_EXTRA_CA_CERTS`, and the test would not prove the new setting.
- `up` also makes a database for the agent host and its Secret, and the realm gets the two URIs of the
  agents console.
- `images` also builds and loads `agent-host` and `agents-console`. The job needs a second release Rust
  build, so the plan checks the free disk space of the runner too.
- The IAM settle lists console pods with a fixed selector, and `check_leaf` knows one CA **[Read]**.
  Both change, or `install a` and `up` fail.
- Phase A installs with TLS on, the agent host on and the agents zone on. The existing phase A and
  journeys specs then prove that the IAM console and the gateway console work with TLS.
- One new phase A spec, as the user `paigasus-kind-root`: make an organization, open it in the agents
  console, and see the agent list with the text "This organization has no agents." The page shows this
  text only when the host reports `agents.registry` and `ListAgents` succeeded, and `ListAgents` asks IAM
  for each call **[Read]**. So the text proves the TLS link. The list is empty because a release image
  has no test model **[Read]**, and an agent with a real model needs a gateway and a provider key.
- Phase B turns off the gateway zone, the agents zone and the agent host, with TLS **on**. The existing
  phase B spec wants no console switcher at all, and the switcher shows with two or more consoles
  **[Read]**, so the agents zone must go off here too. The check that a changed zone map restarts the
  console keeps its meaning.
- A new **phase C** turns off only TLS. Its spec logs in and loads the organizations of the IAM console.
  This proves the rollback alone, and plain text keeps a cluster test.
- The step timeouts and the job timeout in `chart.yml` grow with the two images and phase C. The path
  filter for pull requests gets the IAM TLS module and the SDK transport.

The kind job is not a required check, so the PR must show a green run of it.

## 10. Documents

- `docs/ops/RUNBOOK-chart.md`: a new section for § 8, the values table, the refusals, the "What
  restarts what" table, and section 12, which today says that an extra TLS address is needed.
- `docs/ops/RUNBOOK-agent-host.md` section 6: the worker can now use the IAM of the chart.
- `charts/paigasus/README.md`, `charts/CLAUDE.md`, and the comments at `zones.iam.backend` and
  `zones.gateway.backend` in `values.yaml`, and the refusal text in `_helpers.tpl` that says no TLS
  design exists. The refusal stays. Its reason is now that the chart has no values for the settings and
  secrets of the gateway.
- `rs/CLAUDE.md`: its list of CA settings gets the console setting, marked REPLACE.
- ADR-0033 in Notion, written before the code.
- `iam.toml.example`, the `.env.local.example` files, `ci/kind/README.md`, and the two alerts.

## 11. Acceptance criteria and their proof

| Criterion of the issue | Proof |
|---|---|
| The agent host of the chart connects over TLS and reports `agents.registry` | Kind, phase A: the agent list spec. The console shows no agent page without that capability |
| The agents console shows the agent list in the kind test | The same spec |
| The IAM console and the gateway console work with TLS | Kind, phase A and journeys |
| Without the new values the render does not change | The existing golden files, unchanged |
| A wrong or missing certificate stops IAM with a clear error and no key material | The loader and boot tests |
| Renewal is documented, and a test covers it | § 8 and the renewal test |

## 12. Left to the builder

The lock type of the resolver, the exact error texts, the names of helpers and test rows, and the
split into commits. One PR **[Sven, by no objection]**.
