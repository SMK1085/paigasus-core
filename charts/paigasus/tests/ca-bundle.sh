#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# oidc.caBundle (SMA-513 PR 3, spec § 5). The value lets every pod trust an IdP whose chain ends at
# a private CA. One row per property:
#   set, set-custom-key, set-dotted-key
#                   each of the three Deployments mounts ONE key of the ConfigMap read-only through
#                   `items` (so a missing key stops the pod at volume setup, before Node can start
#                   with only a warning), gets its own env key in the POD env, and no version
#                   annotation while version is unset.
#   unset, null-cabundle
#                   nothing of it renders. render.sh's golden files pin the bytes; this row names
#                   the property. `null-cabundle` is `helm upgrade --reuse-values` from a release
#                   made before the value existed (Review Focus 1).
#   version-strings, version-numbers
#                   a version change restarts all three pods (every spec.template differs), and a
#                   NUMERIC version (an int64 from --set) still renders (Review Focus 1).
# The T rows, below the oidc.caBundle rows, check zones.iam.backend.grpcTls (SMA-972).
# The H rows, below the T rows, check agentHost.grpcTls (SMA-1064).
# Every row runs after a failure. python3 must have PyYAML, as for env.sh; repo:helm-render puts
# its venv first on PATH. Use only DOUBLE quotes inside the python3 blocks.
set -euo pipefail
export PROTO_REPORTER=text
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CHART="$(cd "$HERE/.." && pwd)"
# The eighth copy of the required values (ci/helm-render/README.md, residual risk 4). The gateway
# zone is ON, so each row sees all three Deployments.
#
# reuse-values-no-key
#                   `helm upgrade --reuse-values` from a release made before oidc.caBundle existed,
#                   with only existingConfigMap newly set: the release has no `key` at all (not an
#                   empty string). `paigasus.idpCaKey`'s dig default must be "ca.crt" so this still
#                   renders, not the empty-key refusal (Review Focus 1).
BASE=(
  --kube-version 1.31.0
  --set ingress.host=console.example.test
  --set ingress.tlsSecretName=console-tls
  --set oidc.issuer=https://idp.example.test/realms/paigasus
  --set oidc.clientId=paigasus-console
  --set oidc.existingSecret=paigasus-console-secret
  --set postgres.existingSecret=paigasus-postgres-secret
  --set zones.iam.backend.apiKeysPepperSecret=paigasus-iam-pepper
  --set zones.gateway.backend.url=http://gw.example.test:8088
  --set zones.gateway.enabled=true
  "$@"
)
ec=0

# The "${X[@]+...}" guards below are load-bearing, not noise. MEASURED: bash 3.2.57
# treats "${A[@]}" on an EMPTY array as an unbound variable under `set -u`, so a
# no-argument run would abort before the first row. bash 5.x does not. Some gates in
# this repo run under 3.2.

# Renders go to files, not through a pipe: a Linux runner holds the whole render in its pipe, a
# 512-byte host pipe does not (ci/helm-render/README.md, residual risk 5).
TMP="$(mktemp -d "${TMPDIR:-/tmp}/ca-bundle.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT

# render <name> <helm args...>: writes $TMP/<name>.yaml. On failure it reports, sets ec=1 and
# returns 1, and the caller skips the rest of its row.
render() {
  local name="$1"; shift
  if ! helm template paigasus "$CHART" "${BASE[@]+"${BASE[@]}"}" "$@" >"$TMP/$name.yaml" 2>"$TMP/$name.err"; then
    echo "FAIL [$name]: render failed"; cat "$TMP/$name.err"; ec=1; return 1
  fi
}

# verdict <label> <set|unset> <key> <render file>
verdict() {
  local label="$1" mode="$2" key="$3" file="$4" out
  if ! out="$(MODE="$mode" KEY="$key" python3 -c '
import os, sys, yaml
mode, key = os.environ["MODE"], os.environ["KEY"]
mount = "/etc/paigasus/idp-ca"
with open(sys.argv[1]) as fh:
    raw = fh.read()
docs = [d for d in yaml.safe_load_all(raw) if d]
deps = {}
for d in docs:
    if d.get("kind") == "Deployment":
        deps[d["spec"]["template"]["metadata"]["labels"]["app.kubernetes.io/name"]] = d
env_of = {"iam-console": "NODE_EXTRA_CA_CERTS", "gateway-console": "NODE_EXTRA_CA_CERTS", "iam-backend": "IAM_AUTHN__EXTRA_CA_BUNDLE_PATH"}
problems = []
if sorted(deps) != sorted(env_of):
    problems.append("Deployments are [" + ", ".join(sorted(deps)) + "], want [" + ", ".join(sorted(env_of)) + "]")
for name in sorted(env_of):
    d = deps.get(name)
    if d is None:
        continue
    tpl = d["spec"]["template"]
    pod = tpl["spec"]
    c = pod["containers"][0]
    vols = [v for v in pod.get("volumes") or [] if v.get("name") == "idp-ca"]
    mounts = [m for m in c.get("volumeMounts") or [] if m.get("name") == "idp-ca"]
    envs = [e for e in c.get("env") or [] if e.get("name") in ("NODE_EXTRA_CA_CERTS", "IAM_AUTHN__EXTRA_CA_BUNDLE_PATH")]
    if mode == "set":
        want_vol = [{"name": "idp-ca", "configMap": {"name": "paigasus-idp-ca", "items": [{"key": key, "path": key}]}}]
        want_mount = [{"name": "idp-ca", "mountPath": mount, "readOnly": True}]
        want_env = [{"name": env_of[name], "value": mount + "/" + key}]
        if vols != want_vol:
            problems.append(name + ": volume is " + repr(vols) + ", want " + repr(want_vol))
        if mounts != want_mount:
            problems.append(name + ": volumeMount is " + repr(mounts) + ", want " + repr(want_mount))
        if envs != want_env:
            problems.append(name + ": CA env is " + repr(envs) + ", want " + repr(want_env))
    elif vols or mounts or envs:
        problems.append(name + ": renders " + repr(vols + mounts + envs) + " with oidc.caBundle unset")
    if "checksum/idp-ca" in (tpl["metadata"].get("annotations") or {}):
        problems.append(name + ": checksum/idp-ca renders, but oidc.caBundle.version is unset")
for d in docs:
    if d.get("kind") == "ConfigMap" and "NODE_EXTRA_CA_CERTS" in (d.get("data") or {}):
        problems.append(d["metadata"]["name"] + " carries NODE_EXTRA_CA_CERTS; it belongs in the pod env")
if mode == "unset":
    for needle in ("idp-ca", "NODE_EXTRA_CA_CERTS", "EXTRA_CA_BUNDLE"):
        if needle in raw:
            problems.append("the render contains " + needle)
print("|".join(problems) if problems else "OK")' "$file" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

# differ <file 1> <file 2>: all three pod templates must differ (the check-3 style).
differ() {
  python3 -c '
import sys, yaml
def templates(path):
    with open(path) as fh:
        docs = [d for d in yaml.safe_load_all(fh) if d]
    return {d["spec"]["template"]["metadata"]["labels"]["app.kubernetes.io/name"]: d["spec"]["template"] for d in docs if d.get("kind") == "Deployment"}
a, b = templates(sys.argv[1]), templates(sys.argv[2])
want = ["gateway-console", "iam-backend", "iam-console"]
problems = []
if sorted(a) != want or sorted(b) != want:
    problems.append("Deployments are " + repr(sorted(a)) + " and " + repr(sorted(b)) + ", want " + repr(want))
problems += [n + ": spec.template is equal; it must differ" for n in want if n in a and n in b and a[n] == b[n]]
for n in want:
    if n in b and "checksum/idp-ca" not in (b[n]["metadata"].get("annotations") or {}):
        problems.append(n + ": no checksum/idp-ca annotation while oidc.caBundle.version is set")
print("|".join(problems) if problems else "OK")' "$1" "$2"
}

row_set() {  # row_set <label> <key> <helm args...>
  local label="$1" key="$2"; shift 2
  render "$label" "$@" || return 0
  verdict "$label" set "$key" "$TMP/$label.yaml"
}

row_unset() {  # row_unset <label> [helm args...]
  local label="$1"; shift
  render "$label" "$@" || return 0
  verdict "$label" unset ca.crt "$TMP/$label.yaml"
}

row_version() {  # row_version <label> <version 1> <version 2>
  local label="$1" v1="$2" v2="$3" out
  render "$label-1" --set oidc.caBundle.existingConfigMap=paigasus-idp-ca --set "oidc.caBundle.version=$v1" || return 0
  render "$label-2" --set oidc.caBundle.existingConfigMap=paigasus-idp-ca --set "oidc.caBundle.version=$v2" || return 0
  if ! out="$(differ "$TMP/$label-1.yaml" "$TMP/$label-2.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

row_set "set" ca.crt --set oidc.caBundle.existingConfigMap=paigasus-idp-ca
row_set "set-custom-key" bundle.pem --set oidc.caBundle.existingConfigMap=paigasus-idp-ca --set oidc.caBundle.key=bundle.pem
row_set "set-dotted-key" idp-root.ca.pem --set oidc.caBundle.existingConfigMap=paigasus-idp-ca --set oidc.caBundle.key=idp-root.ca.pem
row_set "reuse-values-no-key" ca.crt --set oidc.caBundle.existingConfigMap=paigasus-idp-ca --set oidc.caBundle.key=null
row_unset "unset"
row_unset "null-cabundle" --set oidc.caBundle=null
row_version "version-strings" v1 v2
row_version "version-numbers" 1 2

# zones.iam.backend.grpcTls (SMA-972, spec § 6). Every zone and the agent host are on, so each row
# sees the IAM pod and its four clients: three consoles and the agent host. The configToml here
# names an IAM outside the chart. The golden case iam-grpc-tls of render.sh names the chart's own.
#   T1 same-secret  One Secret holds the certificate and the CA, as cert-manager writes it. IAM
#                   mounts exactly tls.crt and tls.key. Each client mounts exactly the one CA key,
#                   and its pod template never names tls.key.
#   T2 config-map   The CA comes from a ConfigMap, under a custom key.
#   T3 public-ca    No caBundle: IAM serves TLS, and no client gets a mount or an env entry.
#   T4 both-cas     oidc.caBundle and this bundle together: two volumes and both env names.
#   T5 version-strings, T6 version-numbers
#                   A version change alters each client and not IAM.
#   T7 null-ca-tls  caBundle: null beside a certificate Secret is T3.
#   T8 to T12       Not set, in five forms, renders byte for byte the plain-text render. T10 to T12
#                   use a copy of the chart without the grpcTls key. This is a release from before
#                   SMA-972 with --reuse-values, and Helm then keeps a nil value.
#   T13 to T16      caBundle.key is absent or nil, in four forms: each client mounts ca.crt.
# A row counter reds the script when a T row call line is deleted.
TLS_ROWS=0
TLS_ROWS_WANT=16
GT=zones.iam.backend.grpcTls
TLS_BASE=(
  -f "$HERE/agent-host/values.yaml"
  --set zones.agents.enabled=true
  --set agentHost.grpcPort=9096
  --set-file "agentHost.configToml=$HERE/agent-host/agent-host-grpc.toml"
)

# check_tls <label> <CA source: secret, configMap or none> <CA key> <idp-ca: yes or no> <helm args...>
check_tls() {
  local label="$1" source="$2" key="$3" idp="$4" out; shift 4
  TLS_ROWS=$((TLS_ROWS + 1))
  render "$label" "${TLS_BASE[@]}" --set "$GT.existingSecret=iam-grpc-tls" "$@" || return 0
  if ! out="$(SOURCE="$source" KEY="$key" IDP="$idp" python3 -c '
import json, os, sys, yaml
source, key, idp = os.environ["SOURCE"], os.environ["KEY"], os.environ["IDP"] == "yes"
with open(sys.argv[1]) as fh:
    docs = [d for d in yaml.safe_load_all(fh) if d]
deps = {d["spec"]["template"]["metadata"]["labels"]["app.kubernetes.io/name"]: d["spec"]["template"] for d in docs if d.get("kind") == "Deployment"}
consoles = ["agents-console", "gateway-console", "iam-console"]
clients = ["agent-host"] + consoles
problems = []
def want(what, got, expected):
    if got != expected:
        problems.append(what + " is " + repr(got) + ", want " + repr(expected))
want("the Deployments", sorted(deps), sorted(clients + ["iam-backend"]))
def parts(name, prefix):
    pod = deps[name]["spec"]
    c = pod["containers"][0]
    return ([v for v in pod.get("volumes") or [] if v["name"].startswith(prefix)],
            [m for m in c.get("volumeMounts") or [] if m["name"].startswith(prefix)],
            {e["name"]: e.get("value") for e in c.get("env") or []})
if not problems:
    # IAM: the two certificate files, readable by group 65532, and never the client CA.
    vols, mounts, env = parts("iam-backend", "iam-grpc")
    want("iam-backend volumes", vols, [{"name": "iam-grpc-tls", "secret": {"secretName": "iam-grpc-tls", "defaultMode": 0o440, "items": [{"key": "tls.crt", "path": "tls.crt"}, {"key": "tls.key", "path": "tls.key"}]}}])
    want("iam-backend mounts", mounts, [{"name": "iam-grpc-tls", "mountPath": "/etc/paigasus/iam-grpc-tls", "readOnly": True}])
    want("iam-backend fsGroup", deps["iam-backend"]["spec"]["securityContext"].get("fsGroup"), 65532)
    want("IAM_GRPC_TLS__CERT_PATH", env.get("IAM_GRPC_TLS__CERT_PATH"), "/etc/paigasus/iam-grpc-tls/tls.crt")
    want("IAM_GRPC_TLS__KEY_PATH", env.get("IAM_GRPC_TLS__KEY_PATH"), "/etc/paigasus/iam-grpc-tls/tls.key")
    urls = [d["data"]["PAIGASUS_IAM_GRPC_URL"] for d in docs if d.get("kind") == "ConfigMap" and "PAIGASUS_IAM_GRPC_URL" in d["data"]]
    want("PAIGASUS_IAM_GRPC_URL", urls, ["https://paigasus-paigasus-iam-backend:9090"])
    for name in clients:
        vols, mounts, env = parts(name, "iam-grpc")
        items = [{"key": key, "path": key}]
        if source == "secret":
            want_vols = [{"name": "iam-grpc-ca", "secret": {"secretName": "iam-grpc-tls", "items": items}}]
        elif source == "configMap":
            want_vols = [{"name": "iam-grpc-ca", "configMap": {"name": "iam-grpc-ca-bundle", "items": items}}]
        else:
            want_vols = []
        want(name + " volumes", vols, want_vols)
        want(name + " mounts", mounts, [{"name": "iam-grpc-ca", "mountPath": "/etc/paigasus/iam-grpc-ca", "readOnly": True}] if want_vols else [])
        want(name + " PAIGASUS_IAM_GRPC_CA_PATH", env.get("PAIGASUS_IAM_GRPC_CA_PATH"), "/etc/paigasus/iam-grpc-ca/" + key if want_vols and name in consoles else None)
        if "tls.key" in json.dumps(deps[name]):
            problems.append(name + ": the pod template names tls.key")
        if "checksum/iam-grpc-ca" in deps[name]["metadata"]["annotations"]:
            problems.append(name + ": checksum/iam-grpc-ca renders, but caBundle.version is unset")
    for name in consoles:
        vols, mounts, env = parts(name, "idp-ca")
        want(name + " idp-ca volumes, mounts and env", (len(vols), len(mounts), "NODE_EXTRA_CA_CERTS" in env), (1, 1, True) if idp else (0, 0, False))
print("|".join(problems) if problems else "OK")' "$TMP/$label.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

# check_tls_version <label> <version 1> <version 2>
check_tls_version() {
  local label="$1" v1="$2" v2="$3" out n
  TLS_ROWS=$((TLS_ROWS + 1))
  for n in 1 2; do
    render "$label-$n" "${TLS_BASE[@]}" --set "$GT.existingSecret=iam-grpc-tls" \
      --set "$GT.caBundle.existingSecret=iam-grpc-tls" --set "$GT.caBundle.version=$v1" || return 0
    v1="$v2"
  done
  if ! out="$(python3 -c '
import sys, yaml
def templates(path):
    with open(path) as fh:
        docs = [d for d in yaml.safe_load_all(fh) if d]
    return {d["spec"]["template"]["metadata"]["labels"]["app.kubernetes.io/name"]: d["spec"]["template"] for d in docs if d.get("kind") == "Deployment"}
a, b = templates(sys.argv[1]), templates(sys.argv[2])
got = sorted(n for n in a if a[n] != b.get(n))
want = ["agent-host", "agents-console", "gateway-console", "iam-console"]
print("OK" if got == want and "iam-backend" in a else "the changed pod templates are " + repr(got) + ", want " + repr(want))' "$TMP/$label-1.yaml" "$TMP/$label-2.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

# check_tls_unset <label> <chart> [helm args...]: the render equals the render with no such value.
check_tls_unset() {
  local label="$1" chart="$2"; shift 2
  TLS_ROWS=$((TLS_ROWS + 1))
  CHART="$chart" render "$label" "${TLS_BASE[@]}" "$@" || return 0
  if cmp "$TMP/$label.yaml" "$TMP/tls-plain.yaml"; then
    echo "  ok [$label]"
  else
    echo "FAIL [$label]: the render is not the plain-text render"; ec=1
  fi
}

check_tls "T1 same-secret" secret ca.crt no --set "$GT.caBundle.existingSecret=iam-grpc-tls"
check_tls "T2 config-map" configMap iam-root.pem no \
  --set "$GT.caBundle.existingConfigMap=iam-grpc-ca-bundle" --set "$GT.caBundle.key=iam-root.pem"
check_tls "T3 public-ca" none - no
check_tls "T4 both-cas" secret ca.crt yes --set "$GT.caBundle.existingSecret=iam-grpc-tls" \
  --set oidc.caBundle.existingConfigMap=paigasus-idp-ca
check_tls_version "T5 version-strings" v1 v2
check_tls_version "T6 version-numbers" 1 2
check_tls "T7 null-ca-tls" none - no --set "$GT.caBundle=null"

# The plain-text render itself must hold nothing of the feature.
if render tls-plain "${TLS_BASE[@]}"; then
  if grep -n 'iam-grpc-tls\|iam-grpc-ca\|IAM_GRPC_TLS\|IAM_GRPC_CA' "$TMP/tls-plain.yaml"; then
    echo "FAIL [tls-plain]: the render holds the lines above with grpcTls unset"; ec=1
  fi
  if ! grep -q 'PAIGASUS_IAM_GRPC_URL: "http://' "$TMP/tls-plain.yaml"; then
    echo "FAIL [tls-plain]: PAIGASUS_IAM_GRPC_URL is not http"; ec=1
  fi
fi
cp -R "$CHART" "$TMP/chart-no-tls"
python3 -c '
import sys, yaml
with open(sys.argv[1]) as fh:
    values = yaml.safe_load(fh)
del values["zones"]["iam"]["backend"]["grpcTls"]
with open(sys.argv[1], "w") as fh:
    yaml.safe_dump(values, fh)' "$TMP/chart-no-tls/values.yaml" || { echo "FAIL [chart-no-tls]: cannot remove grpcTls from values.yaml"; ec=1; }
check_tls_unset "T8 null-tls" "$CHART" --set "$GT=null"
check_tls_unset "T9 null-ca" "$CHART" --set "$GT.caBundle=null"
check_tls_unset "T10 reuse-values-no-key" "$TMP/chart-no-tls"
check_tls_unset "T11 reuse-values-nil-tls" "$TMP/chart-no-tls" --set "$GT=null"
check_tls_unset "T12 reuse-values-nil-ca" "$TMP/chart-no-tls" --set "$GT.existingSecret=null" --set "$GT.caBundle=null"

NO_KEY=(--set "$GT.caBundle.existingConfigMap=iam-grpc-ca-bundle")
printf 'zones:\n  iam:\n    backend:\n      grpcTls:\n        caBundle:\n          key:\n' >"$TMP/nil-key.values.yaml"
check_tls "T13 null-key" configMap ca.crt no "${NO_KEY[@]}" --set "$GT.caBundle.key=null"
check_tls "T14 nil-key-in-a-file" configMap ca.crt no "${NO_KEY[@]}" -f "$TMP/nil-key.values.yaml"
CHART="$TMP/chart-no-tls" check_tls "T15 reuse-values-absent-key" configMap ca.crt no "${NO_KEY[@]}"
CHART="$TMP/chart-no-tls" check_tls "T16 reuse-values-nil-key" configMap ca.crt no "${NO_KEY[@]}" --set "$GT.caBundle.key=null"

if [ "$TLS_ROWS" -lt "$TLS_ROWS_WANT" ]; then
  echo "FAIL [tls rows]: $TLS_ROWS gRPC TLS row(s) ran, want $TLS_ROWS_WANT"; ec=1
fi

# agentHost.grpcTls (SMA-1064). The same base: every zone and the agent host are on. Only
# gateway-console and agents-console call the agent host.
#   H1 same-secret  One Secret holds the certificate and the CA. The agent host mounts exactly tls.crt
#                   and tls.key. The two consoles mount exactly the one CA key. iam-console and
#                   iam-backend get nothing, and no console pod template names tls.key.
#   H2 config-map   The CA comes from a ConfigMap, under a custom key.
#   H3 public-ca    No caBundle: an https address, and no console gets a mount or an env entry.
#   H4 all-cas      oidc.caBundle and the CA of IAM together with this one.
#   H5 version      A version change alters the two consoles only.
#   H6 to H10       Not set, in five forms, renders byte for byte the plain-text render. H8 to H10 use a
#                   copy of the chart without the grpcTls key, as --reuse-values gives.
AG_ROWS=0
AG_ROWS_WANT=10
AG=agentHost.grpcTls
# R12 refuses TLS with a tag up to 0.10.1. The rows H1 to H5 name the first tag with TLS.
AG_TAG=(--set-string agentHost.image.tag=0.11.0)

# check_agent_tls <label> <CA source: secret, configMap or none> <CA key> <helm args...>
check_agent_tls() {
  local label="$1" source="$2" key="$3" out; shift 3
  AG_ROWS=$((AG_ROWS + 1))
  render "$label" "${TLS_BASE[@]}" "${AG_TAG[@]}" --set "$AG.existingSecret=agent-host-grpc-tls" "$@" || return 0
  if ! out="$(SOURCE="$source" KEY="$key" python3 -c '
import json, os, sys, yaml
source, key = os.environ["SOURCE"], os.environ["KEY"]
with open(sys.argv[1]) as fh:
    docs = [d for d in yaml.safe_load_all(fh) if d]
deps = {d["spec"]["template"]["metadata"]["labels"]["app.kubernetes.io/name"]: d["spec"]["template"] for d in docs if d.get("kind") == "Deployment"}
problems = []
def want(what, got, expected):
    if got != expected:
        problems.append(what + " is " + repr(got) + ", want " + repr(expected))
want("the Deployments", sorted(deps), ["agent-host", "agents-console", "gateway-console", "iam-backend", "iam-console"])
def parts(name):
    pod = deps[name]["spec"]
    c = pod["containers"][0]
    return ([v for v in pod.get("volumes") or [] if v["name"].startswith("agent-host-grpc")],
            [m for m in c.get("volumeMounts") or [] if m["name"].startswith("agent-host-grpc")],
            {e["name"]: e.get("value") for e in c.get("env") or []})
if not problems:
    vols, mounts, env = parts("agent-host")
    want("agent-host volumes", vols, [{"name": "agent-host-grpc-tls", "secret": {"secretName": "agent-host-grpc-tls", "defaultMode": 0o440, "items": [{"key": "tls.crt", "path": "tls.crt"}, {"key": "tls.key", "path": "tls.key"}]}}])
    want("agent-host mounts", mounts, [{"name": "agent-host-grpc-tls", "mountPath": "/etc/paigasus/agent-host-grpc-tls", "readOnly": True}])
    want("agent-host fsGroup", deps["agent-host"]["spec"]["securityContext"].get("fsGroup"), 65532)
    want("AGENT_HOST_GRPC_TLS__CERT_PATH", env.get("AGENT_HOST_GRPC_TLS__CERT_PATH"), "/etc/paigasus/agent-host-grpc-tls/tls.crt")
    want("AGENT_HOST_GRPC_TLS__KEY_PATH", env.get("AGENT_HOST_GRPC_TLS__KEY_PATH"), "/etc/paigasus/agent-host-grpc-tls/tls.key")
    urls = [d["data"]["PAIGASUS_AGENTS_GRPC_URL"] for d in docs if d.get("kind") == "ConfigMap" and "PAIGASUS_AGENTS_GRPC_URL" in d["data"]]
    want("PAIGASUS_AGENTS_GRPC_URL", urls, ["https://paigasus-paigasus-agent-host:9096"])
    for name in ["agents-console", "gateway-console", "iam-console", "iam-backend"]:
        vols, mounts, env = parts(name)
        items = [{"key": key, "path": key}]
        want_vols = []
        if name in ("agents-console", "gateway-console"):
            if source == "secret":
                want_vols = [{"name": "agent-host-grpc-ca", "secret": {"secretName": "agent-host-grpc-tls", "items": items}}]
            elif source == "configMap":
                want_vols = [{"name": "agent-host-grpc-ca", "configMap": {"name": "agent-host-grpc-ca-bundle", "items": items}}]
        want(name + " volumes", vols, want_vols)
        want(name + " mounts", mounts, [{"name": "agent-host-grpc-ca", "mountPath": "/etc/paigasus/agent-host-grpc-ca", "readOnly": True}] if want_vols else [])
        want(name + " PAIGASUS_AGENTS_GRPC_CA_PATH", env.get("PAIGASUS_AGENTS_GRPC_CA_PATH"), "/etc/paigasus/agent-host-grpc-ca/" + key if want_vols else None)
        if name.endswith("-console") and "tls.key" in json.dumps(deps[name]):
            problems.append(name + ": the pod template names tls.key")
        if "checksum/agent-host-grpc-ca" in deps[name]["metadata"]["annotations"]:
            problems.append(name + ": checksum/agent-host-grpc-ca renders, but caBundle.version is unset")
print("|".join(problems) if problems else "OK")' "$TMP/$label.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

# check_agent_tls_unset <label> <chart> [helm args...]: the render equals the plain-text render.
check_agent_tls_unset() {
  local label="$1" chart="$2"; shift 2
  AG_ROWS=$((AG_ROWS + 1))
  CHART="$chart" render "$label" "${TLS_BASE[@]}" "$@" || return 0
  if cmp "$TMP/$label.yaml" "$TMP/tls-plain.yaml"; then
    echo "  ok [$label]"
  else
    echo "FAIL [$label]: the render is not the plain-text render"; ec=1
  fi
}

check_agent_tls "H1 same-secret" secret ca.crt --set "$AG.caBundle.existingSecret=agent-host-grpc-tls"
check_agent_tls "H2 config-map" configMap agents-root.pem \
  --set "$AG.caBundle.existingConfigMap=agent-host-grpc-ca-bundle" --set "$AG.caBundle.key=agents-root.pem"
check_agent_tls "H3 public-ca" none -
check_agent_tls "H4 all-cas" secret ca.crt --set "$AG.caBundle.existingSecret=agent-host-grpc-tls" \
  --set oidc.caBundle.existingConfigMap=paigasus-idp-ca \
  --set "$GT.existingSecret=iam-grpc-tls" --set "$GT.caBundle.existingConfigMap=iam-grpc-ca-bundle"

AG_ROWS=$((AG_ROWS + 1))
AG_CA=("${AG_TAG[@]}" --set "$AG.existingSecret=agent-host-grpc-tls" --set "$AG.caBundle.existingSecret=agent-host-grpc-tls")
if render "H5-1" "${TLS_BASE[@]}" "${AG_CA[@]}" --set "$AG.caBundle.version=1" \
  && render "H5-2" "${TLS_BASE[@]}" "${AG_CA[@]}" --set "$AG.caBundle.version=2"; then
  if ! out="$(python3 -c '
import sys, yaml
def templates(path):
    with open(path) as fh:
        docs = [d for d in yaml.safe_load_all(fh) if d]
    return {d["spec"]["template"]["metadata"]["labels"]["app.kubernetes.io/name"]: d["spec"]["template"] for d in docs if d.get("kind") == "Deployment"}
a, b = templates(sys.argv[1]), templates(sys.argv[2])
got = sorted(n for n in a if a[n] != b.get(n))
want = ["agents-console", "gateway-console"]
print("OK" if got == want and "agent-host" in a else "the changed pod templates are " + repr(got) + ", want " + repr(want))' "$TMP/H5-1.yaml" "$TMP/H5-2.yaml" 2>&1)"; then
    echo "FAIL [H5 version]: the checker failed"; printf '%s\n' "$out"; ec=1
  elif [ "$out" = "OK" ]; then echo "  ok [H5 version]"; else echo "FAIL [H5 version]: $out"; ec=1; fi
fi

if grep -n 'agent-host-grpc-tls\|agent-host-grpc-ca\|AGENT_HOST_GRPC_TLS\|AGENTS_GRPC_CA' "$TMP/tls-plain.yaml"; then
  echo "FAIL [agent-plain]: the render holds the lines above with agentHost.grpcTls unset"; ec=1
fi
if ! grep -q 'PAIGASUS_AGENTS_GRPC_URL: "http://' "$TMP/tls-plain.yaml"; then
  echo "FAIL [agent-plain]: PAIGASUS_AGENTS_GRPC_URL is not http"; ec=1
fi
cp -R "$CHART" "$TMP/chart-no-agent-tls"
python3 -c '
import sys, yaml
with open(sys.argv[1]) as fh:
    values = yaml.safe_load(fh)
del values["agentHost"]["grpcTls"]
with open(sys.argv[1], "w") as fh:
    yaml.safe_dump(values, fh)' "$TMP/chart-no-agent-tls/values.yaml" || { echo "FAIL [chart-no-agent-tls]: cannot remove grpcTls from values.yaml"; ec=1; }
check_agent_tls_unset "H6 null-tls" "$CHART" --set "$AG=null"
check_agent_tls_unset "H7 null-ca" "$CHART" --set "$AG.caBundle=null"
check_agent_tls_unset "H8 reuse-values-no-key" "$TMP/chart-no-agent-tls"
check_agent_tls_unset "H9 reuse-values-nil-tls" "$TMP/chart-no-agent-tls" --set "$AG=null"
check_agent_tls_unset "H10 reuse-values-nil-ca" "$TMP/chart-no-agent-tls" --set "$AG.existingSecret=null" --set "$AG.caBundle=null"

if [ "$AG_ROWS" -lt "$AG_ROWS_WANT" ]; then
  echo "FAIL [agent tls rows]: $AG_ROWS agent-host gRPC TLS row(s) ran, want $AG_ROWS_WANT"; ec=1
fi

# The gateway gRPC address and its CA (SMA-1159): zones.gateway.backend.grpcUrl and
# grpcTls.caBundle. Only gateway-console gets them, in its pod env and not in a shared ConfigMap.
GW=zones.gateway.backend

# check_gateway_grpc <label> <url or ""> <CA kind or ""> <CA file or ""> <render>
check_gateway_grpc() {
  local out
  if ! out="$(URL="$2" KIND="$3" KEY="$4" python3 -c '
import os, sys, yaml
url, kind, key = os.environ["URL"], os.environ["KIND"], os.environ["KEY"]
mount = "/etc/paigasus/gateway-grpc-ca"
with open(sys.argv[1]) as fh:
    docs = [d for d in yaml.safe_load_all(fh) if d]
bad = []
for d in docs:
    if d.get("kind") == "ConfigMap":
        bad += ["ConfigMap %s holds %s" % (d["metadata"]["name"], k) for k in d.get("data", {}) if k.startswith("PAIGASUS_GATEWAY_GRPC")]
deps = {d["spec"]["template"]["metadata"]["labels"]["app.kubernetes.io/name"]: d["spec"]["template"] for d in docs if d.get("kind") == "Deployment"}
if "gateway-console" not in deps:
    bad.append("no gateway-console Deployment")
for name, tpl in deps.items():
    spec = tpl["spec"]
    c = spec["containers"][0]
    env = {e["name"]: e.get("value") for e in c.get("env", []) if e["name"].startswith("PAIGASUS_GATEWAY_GRPC")}
    vols = [v for v in spec.get("volumes", []) if v["name"] == "gateway-grpc-ca"]
    mounts = [m for m in c.get("volumeMounts", []) if m["name"] == "gateway-grpc-ca"]
    want = {}
    if name == "gateway-console" and url:
        want["PAIGASUS_GATEWAY_GRPC_URL"] = url
        if kind:
            want["PAIGASUS_GATEWAY_GRPC_CA_PATH"] = mount + "/" + key
    if env != want:
        bad.append("%s env %r, want %r" % (name, env, want))
    if name == "gateway-console" and kind:
        source = {"configMap": {"name": "gw-ca"}, "secret": {"secretName": "gw-ca"}}[kind]
        source["items"] = [{"key": key, "path": key}]
        if vols != [{"name": "gateway-grpc-ca", kind: source}]:
            bad.append("%s volume %r" % (name, vols))
        if mounts != [{"name": "gateway-grpc-ca", "mountPath": mount, "readOnly": True}]:
            bad.append("%s mount %r" % (name, mounts))
    elif vols or mounts:
        bad.append("%s has the volume or the mount" % name)
print("OK" if not bad else "; ".join(bad))' "$5" 2>&1)"; then
    echo "FAIL [$1]: the checker failed"; printf '%s\n' "$out"; ec=1
  elif [ "$out" = "OK" ]; then echo "  ok [$1]"; else echo "FAIL [$1]: $out"; ec=1; fi
}

GW_URL=https://gw.example.test:8089
if render "G1" "${TLS_BASE[@]}" --set "$GW.grpcUrl=$GW_URL" --set "$GW.grpcTls.caBundle.existingConfigMap=gw-ca"; then
  check_gateway_grpc "G1 config-map" "$GW_URL" configMap ca.crt "$TMP/G1.yaml"
fi
if render "G2" "${TLS_BASE[@]}" --set "$GW.grpcUrl=$GW_URL" --set "$GW.grpcTls.caBundle.existingSecret=gw-ca" --set "$GW.grpcTls.caBundle.key=root.pem"; then
  check_gateway_grpc "G2 secret" "$GW_URL" secret root.pem "$TMP/G2.yaml"
fi
if render "G3" "${TLS_BASE[@]}" --set "$GW.grpcUrl=$GW_URL"; then
  check_gateway_grpc "G3 address with no CA" "$GW_URL" "" "" "$TMP/G3.yaml"
fi
if render "G4" "${TLS_BASE[@]}"; then
  check_gateway_grpc "G4 unset" "" "" "" "$TMP/G4.yaml"
fi
# --reuse-values from a release made before the two values existed.
cp -R "$CHART" "$TMP/chart-no-gateway-grpc"
python3 -c '
import sys, yaml
with open(sys.argv[1]) as fh:
    values = yaml.safe_load(fh)
for name in ("grpcUrl", "grpcTls"):
    del values["zones"]["gateway"]["backend"][name]
with open(sys.argv[1], "w") as fh:
    yaml.safe_dump(values, fh)' "$TMP/chart-no-gateway-grpc/values.yaml" || { echo "FAIL [chart-no-gateway-grpc]: cannot remove the values"; ec=1; }
for extra in "" "--set $GW.grpcTls=null"; do
  # shellcheck disable=SC2086
  if CHART="$TMP/chart-no-gateway-grpc" render "G5" "${TLS_BASE[@]}" $extra; then
    check_gateway_grpc "G5 reuse-values $extra" "" "" "" "$TMP/G5.yaml"
  fi
done
if render "G6-1" "${TLS_BASE[@]}" --set "$GW.grpcUrl=$GW_URL" --set "$GW.grpcTls.caBundle.existingConfigMap=gw-ca" --set "$GW.grpcTls.caBundle.version=1" \
  && render "G6-2" "${TLS_BASE[@]}" --set "$GW.grpcUrl=$GW_URL" --set "$GW.grpcTls.caBundle.existingConfigMap=gw-ca" --set "$GW.grpcTls.caBundle.version=2"; then
  if ! out="$(python3 -c '
import sys, yaml
def templates(path):
    with open(path) as fh:
        docs = [d for d in yaml.safe_load_all(fh) if d]
    return {d["spec"]["template"]["metadata"]["labels"]["app.kubernetes.io/name"]: d["spec"]["template"] for d in docs if d.get("kind") == "Deployment"}
a, b = templates(sys.argv[1]), templates(sys.argv[2])
got = sorted(n for n in a if a[n] != b.get(n))
print("OK" if got == ["gateway-console"] else "the changed pod templates are " + repr(got))' "$TMP/G6-1.yaml" "$TMP/G6-2.yaml" 2>&1)"; then
    echo "FAIL [G6 version]: the checker failed"; printf '%s\n' "$out"; ec=1
  elif [ "$out" = "OK" ]; then echo "  ok [G6 version]"; else echo "FAIL [G6 version]: $out"; ec=1; fi
fi

if [ "$ec" -eq 0 ]; then echo "== chart ca-bundle OK =="; fi
exit "$ec"
