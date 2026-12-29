#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Every environment key a console needs with no default must actually REACH the container.
#
# MEASURED before this test existed: the secrets arrived through `envFrom.secretRef`, which turns
# each Secret KEY into an env var NAME. The documented keys are hyphenated (`oidc-client-secret`,
# `session-redis-url`), a hyphen is illegal in an env var name, and the kubelet SKIPS such keys
# rather than failing — it records an InvalidVariableNames event and starts the container anyway.
# So PAIGASUS_OIDC_CLIENT_SECRET and PAIGASUS_SESSION_REDIS_URL never arrived, and because
# PAIGASUS_SESSION_STORE is forced to `redis`, readiness could never succeed. `helm template`,
# `helm lint` and the golden files all rendered it happily: the defect is in what the NAMES mean
# to the kubelet, not in the YAML's shape.
#
# The ten keys below are the ones @paigasus/auth, @paigasus/discovery and each app's own
# lib/config.ts declare with no default. Anything missing here is a pod that fails its
# configuration parse on the first request.
#
# The script also checks the IAM backend's IAM_AUTHN__ISSUERS value (SMA-678, check_audience).
# One row per property of oidc.audience:
#   A1 unset        The audience is oidc.clientId. The "oidc.audience is set" comment is absent.
#   A2 reuse-values-no-key
#                   This is `helm upgrade --reuse-values` from a release made before the key
#                   existed. The template reads nil. The audience is still oidc.clientId.
#   A3 set          The value REPLACES oidc.clientId. The exact compare proves a list of one.
#   A4 number       An int64 from --set renders as the string "12345". It is not a rune literal.
#   A5 number-in-file
#                   A number in a values file is a float64. It also renders as the string "12345".
#   A6 restart-scope
#                   A change of the value changes the IAM pod template. It does not change a
#                   console pod template.
# A row counter reds the script when a row call line is deleted.
#
# The script also checks the SMA-691 warning annotation paigasus.io/iam-audience-warning on the
# IAM backend Deployment (check_warning, check_warning_restart). One row per input:
#   W1 default      The annotation is present. The key occurs once in the whole render.
#   W2 reuse-values-no-key
#                   `--set oidc.acknowledgeClientIdAudience=null`. The template reads nil. Present.
#   W3 explicit-equal
#                   oidc.audience is set to the client id. Present.
#   W4 distinct     oidc.audience differs from the client id. Absent.
#   W5 acknowledged The acknowledgement equals the client id. Absent.
#   W6 bool-true    The acknowledgement is the bool true. Present.
#   W7 string-false The acknowledgement is the string "false". Present.
#   W8 stale-ack    The acknowledgement names another client id. Present.
#   W9 pod-template The key is not in spec.template.metadata.annotations.
#   W10 number-in-file
#                   The acknowledgement 12345 from a values file (a float64) equals the client id
#                   12345. Absent.
#   W11 large-number-in-file
#                   The acknowledgement 1000000 from a values file renders as "1e+06". It does not
#                   equal the client id "1000000". Present.
#   W12 case-differs
#                   The compare is exact. PAIGASUS-CONSOLE does not acknowledge paigasus-console.
#   W13 gateway-on  The gateway zone is on. The key still occurs once.
#   W14 no-restart  The acknowledgement changes no pod template, so it restarts no pod.
# A second row counter reds the script when a W row call line is deleted.
#
# The script also checks the SMA-691 NOTES text. No offline helm command prints NOTES, so a copy
# of the chart renders the bytes of NOTES.txt through a probe ConfigMap (check_notes_pin,
# check_notes):
#   N0 pin          The bytes of templates/NOTES.txt equal the three lines of the spec.
#   N1 default      The NOTES body, with the audience "paigasus-console".
#   N2 explicit-equal
#                   oidc.audience is set to the client id. The same body.
#   N3 distinct     oidc.audience differs from the client id. Empty.
#   N4 acknowledged The acknowledgement equals the client id. Empty.
#   N5 stale-ack    The acknowledgement names another client id. The body.
#   N6 other-client The client id is not "paigasus-console". The body, with that audience.
# A third row counter reds the script when an N row call line is deleted.
#
# The script also checks the SMA-692 console OIDC values in the console-env ConfigMap
# (check_console_oidc, check_console_oidc_restart):
#   O1 unset        PAIGASUS_OIDC_SCOPES and PAIGASUS_OIDC_AUTHORIZATION_AUDIENCE are absent,
#                   and so are their comment lines.
#   O2 both-set     Both keys hold the exact values.
#   O3 reuse-values-no-key
#                   `--set oidc.scopes=null --set oidc.authorizationAudience=null`. The render
#                   succeeds, both keys are absent, and the D7 check does not fail.
#   O4 number       oidc.audience and oidc.authorizationAudience are both the number 123. The
#                   render succeeds, and the key holds the string "123".
#   O5 restart-scopes
#                   A change of oidc.scopes changes both console pod templates, not the IAM one.
#   O6 restart-audience
#                   A change of oidc.authorizationAudience does the same.
#   O7 tab-scopes   oidc.scopes holds a tab between two tokens. The rendered value holds a single
#                   space instead (final fix I1).
#   O8 newline-scopes
#                   oidc.scopes holds a trailing newline (a YAML block scalar). The rendered
#                   value has no trailing whitespace, and no trailing separator.
#   O9 whitespace-only-scopes
#                   oidc.scopes holds only separator characters. It normalizes to empty, and
#                   renders no key — the same as an absent value, not a refusal.
# A fourth row counter reds the script when an O row call line is deleted.
#   D rows (SMA-700): zones.iam.backend.dpop; see the block above the end of the file.
#   H rows (SMA-753): zones.iam.backend.toolPolicies.historyConditions; the block after the D rows.
#   G rows (SMA-1073): zones.iam.backend.agentGrants.enabled; the block after the H rows.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CHART="$(cd "$HERE/.." && pwd)"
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
  "$@"
)
ec=0

# The "${X[@]+...}" guards below are load-bearing, not noise. MEASURED: bash 3.2.57
# treats "${A[@]}" on an EMPTY array as an unbound variable under `set -u`, so a
# no-argument run would abort before the first row. bash 5.x does not. Some gates in
# this repo run under 3.2.

REQUIRED="PAIGASUS_ZONE PAIGASUS_ZONES PAIGASUS_SERVICES PAIGASUS_IAM_GRPC_URL \
PAIGASUS_PUBLIC_ORIGIN PAIGASUS_OIDC_ISSUER PAIGASUS_OIDC_CLIENT_ID \
PAIGASUS_OIDC_CLIENT_SECRET PAIGASUS_SESSION_STORE PAIGASUS_SESSION_REDIS_URL"

check() {
  local label="$1"; shift
  local out
  if ! out="$(helm template paigasus "$CHART" "${BASE[@]+"${BASE[@]}"}" "$@" 2>&1)"; then
    echo "FAIL [$label]: render failed"; printf '%s\n' "$out"; ec=1; return
  fi
  local verdict
  # Inlined, like every sibling script here. A separate .py under charts/ would be linted by
  # nothing: repo:ruff-ci's corpus is ci/**/*.py and py:lint's is py/, so charts/**/*.py falls
  # between them. Use only DOUBLE quotes inside this block — a single quote would close it.
  verdict="$(printf '%s' "$out" | REQUIRED="$REQUIRED" python3 -c '
import os, sys, yaml
required = set(os.environ["REQUIRED"].split())
docs = [d for d in yaml.safe_load_all(sys.stdin) if d]
cms = {d["metadata"]["name"]: set(d.get("data", {})) for d in docs if d["kind"] == "ConfigMap"}
problems, consoles = [], 0
for d in docs:
    if d["kind"] != "Deployment" or "console" not in d["metadata"]["name"]:
        continue
    consoles += 1
    name = d["metadata"]["name"]
    c = d["spec"]["template"]["spec"]["containers"][0]
    # A key is delivered only if its NAME is a legal env var name. The kubelet drops the rest
    # silently, so a key that merely appears in the YAML is not evidence that it arrives.
    seen = set(e["name"] for e in c.get("env", []))
    for src in c.get("envFrom", []):
        if "configMapRef" in src:
            seen |= cms.get(src["configMapRef"]["name"], set())
        elif "secretRef" in src:
            problems.append(name + " uses envFrom.secretRef: Secret KEYS become env var NAMES, "
                            "and a hyphenated key is skipped without error. Use secretKeyRef.")
    missing = sorted(required - seen)
    if missing:
        problems.append(name + " never receives: " + ", ".join(missing))
    illegal = sorted(n for n in seen if not n.replace("_", "").isalnum() or n[:1].isdigit())
    if illegal:
        problems.append(name + " has illegal env var name(s): " + ", ".join(illegal))
if consoles == 0:
    problems.append("no console Deployment rendered")
print("|".join(problems) if problems
      else "OK {0} console(s), all {1} keys delivered".format(consoles, len(required)))')"
  if [ "${verdict:0:2}" = "OK" ]; then
    echo "  ok [$label]: $verdict"
  else
    echo "FAIL [$label]: $verdict"; ec=1
  fi
}

check "iam only"        --set zones.gateway.enabled=false
check "iam and gateway" --set zones.gateway.enabled=true

# oidc.audience (SMA-678). Renders go to a file. They do not go through a pipe.
# A Linux runner's pipe holds the whole render. A 512-byte host pipe does not.
# See ci/helm-render/README.md, residual risk 5.
TMP="$(mktemp -d "${TMPDIR:-/tmp}/env.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT
AUDIENCE_ROWS=0
AUDIENCE_ROWS_WANT=6

# check_audience <label> <expected audience> <present|absent> [helm args...]
# The third argument is the state of the "oidc.audience is set" YAML comment line.
check_audience() {
  local label="$1" want="$2" comment="$3"; shift 3
  local out
  AUDIENCE_ROWS=$((AUDIENCE_ROWS + 1))
  if ! helm template paigasus "$CHART" "${BASE[@]+"${BASE[@]}"}" "$@" >"$TMP/audience.yaml" 2>"$TMP/audience.err"; then
    echo "FAIL [$label]: render failed"; cat "$TMP/audience.err"; ec=1; return 0
  fi
  if ! out="$(WANT="$want" COMMENT="$comment" python3 -c '
import os, sys, yaml
want = "[{issuer=\"https://idp.example.test/realms/paigasus\",audiences=[\"" + os.environ["WANT"] + "\"]}]"
line = "            # oidc.audience is set: IAM accepts that audience, not the client id."
with open(sys.argv[1]) as fh:
    raw = fh.read()
docs = [d for d in yaml.safe_load_all(raw) if d]
problems = []
deps = [d for d in docs if d.get("kind") == "Deployment"
        and d["spec"]["template"]["metadata"]["labels"].get("app.kubernetes.io/name") == "iam-backend"]
if len(deps) != 1:
    problems.append(str(len(deps)) + " iam-backend Deployment(s), want 1")
else:
    env = deps[0]["spec"]["template"]["spec"]["containers"][0].get("env") or []
    issuers = [e for e in env if e.get("name") == "IAM_AUTHN__ISSUERS"]
    if len(issuers) != 1:
        problems.append(str(len(issuers)) + " IAM_AUTHN__ISSUERS entries, want 1")
    elif issuers[0].get("value") != want:
        problems.append("IAM_AUTHN__ISSUERS is " + repr(issuers[0].get("value")) + ", want " + repr(want))
count = raw.splitlines().count(line)
if os.environ["COMMENT"] == "present" and count != 1:
    problems.append("the oidc.audience comment line renders " + str(count) + " time(s), want 1")
if os.environ["COMMENT"] == "absent" and count != 0:
    problems.append("the oidc.audience comment line renders " + str(count) + " time(s), want 0")
print("|".join(problems) if problems else "OK")' "$TMP/audience.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

# check_audience_restart <label>
# A change of oidc.audience restarts the IAM pod. It does not restart a console pod.
# See docs/ops/RUNBOOK-chart.md § 5. The gateway zone is on. Both consoles are in the render.
check_audience_restart() {
  local label="$1" out
  AUDIENCE_ROWS=$((AUDIENCE_ROWS + 1))
  if ! helm template paigasus "$CHART" "${BASE[@]+"${BASE[@]}"}" --set zones.gateway.enabled=true >"$TMP/restart-1.yaml" 2>"$TMP/restart.err"; then
    echo "FAIL [$label]: render failed"; cat "$TMP/restart.err"; ec=1; return 0
  fi
  if ! helm template paigasus "$CHART" "${BASE[@]+"${BASE[@]}"}" --set zones.gateway.enabled=true --set oidc.audience=api://default >"$TMP/restart-2.yaml" 2>"$TMP/restart.err"; then
    echo "FAIL [$label]: render failed"; cat "$TMP/restart.err"; ec=1; return 0
  fi
  if ! out="$(python3 -c '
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
elif a["iam-backend"] == b["iam-backend"]:
    problems.append("iam-backend: spec.template is equal; it must differ")
problems += [n + ": spec.template differs; it must be equal" for n in ("gateway-console", "iam-console") if n in a and n in b and a[n] != b[n]]
print("|".join(problems) if problems else "OK")' "$TMP/restart-1.yaml" "$TMP/restart-2.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

# A5: a number in a VALUES FILE is a float64. --set gives an int64 instead. See Review Focus 1.
printf 'oidc:\n  audience: 12345\n' >"$TMP/audience-number.yaml"

check_audience "A1 unset"               paigasus-console absent
check_audience "A2 reuse-values-no-key" paigasus-console absent  --set oidc.audience=null
check_audience "A3 set"                 api://default    present --set oidc.audience=api://default
check_audience "A4 number"              12345            present --set oidc.audience=12345
check_audience "A5 number-in-file"      12345            present -f "$TMP/audience-number.yaml"
check_audience_restart "A6 restart-scope"

if [ "$AUDIENCE_ROWS" -lt "$AUDIENCE_ROWS_WANT" ]; then
  echo "FAIL [audience rows]: $AUDIENCE_ROWS audience row(s) ran, want $AUDIENCE_ROWS_WANT"; ec=1
fi

# The IAM audience warning annotation (SMA-691). Renders go to a file, as for check_audience.
WARNING_ROWS=0
WARNING_ROWS_WANT=14

# check_warning <label> <present|absent|pod-template> [helm args...]
#   present       The IAM backend Deployment's metadata.annotations holds the key with the exact
#                 value. The key occurs exactly once in the whole render.
#   absent        The IAM backend Deployment exists. The key occurs nowhere in the render.
#   pod-template  The IAM backend Deployment exists. Its spec.template.metadata.annotations does
#                 not hold the key. A key there restarts the pod on every change.
check_warning() {
  local label="$1" mode="$2"; shift 2
  local out
  WARNING_ROWS=$((WARNING_ROWS + 1))
  if ! helm template paigasus "$CHART" "${BASE[@]+"${BASE[@]}"}" "$@" >"$TMP/warning.yaml" 2>"$TMP/warning.err"; then
    echo "FAIL [$label]: render failed"; cat "$TMP/warning.err"; ec=1; return 0
  fi
  if ! out="$(MODE="$mode" python3 -c '
import os, sys, yaml
key = "paigasus.io/iam-audience-warning"
value = ("the IAM audience equals oidc.clientId, so an ID token passes IAM" + chr(39)
         + "s audience check. See docs/ops/RUNBOOK-chart.md section 6 (SMA-691).")
with open(sys.argv[1]) as fh:
    raw = fh.read()
docs = [d for d in yaml.safe_load_all(raw) if d]
problems = []
deps = [d for d in docs if d.get("kind") == "Deployment"
        and d["spec"]["template"]["metadata"]["labels"].get("app.kubernetes.io/name") == "iam-backend"]
count = raw.count(key)
mode = os.environ["MODE"]
if len(deps) != 1:
    problems.append(str(len(deps)) + " iam-backend Deployment(s), want 1")
elif mode == "present":
    got = (deps[0]["metadata"].get("annotations") or {}).get(key)
    if got != value:
        problems.append("metadata.annotations[" + key + "] is " + repr(got) + ", want " + repr(value))
    if count != 1:
        problems.append("the key occurs " + str(count) + " time(s) in the render, want 1")
elif mode == "absent":
    if count != 0:
        problems.append("the key occurs " + str(count) + " time(s) in the render, want 0")
elif mode == "pod-template":
    if key in (deps[0]["spec"]["template"]["metadata"].get("annotations") or {}):
        problems.append("spec.template.metadata.annotations holds " + key + ", want it absent")
else:
    problems.append("unknown mode " + repr(mode))
print("|".join(problems) if problems else "OK")' "$TMP/warning.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

# check_warning_restart <label>
# The acknowledgement changes only Deployment metadata. It does not change a pod template, so it
# restarts no pod. The gateway zone is on, so all three Deployments are in both renders.
check_warning_restart() {
  local label="$1" out
  WARNING_ROWS=$((WARNING_ROWS + 1))
  if ! helm template paigasus "$CHART" "${BASE[@]+"${BASE[@]}"}" --set zones.gateway.enabled=true >"$TMP/warn-restart-1.yaml" 2>"$TMP/warn-restart.err"; then
    echo "FAIL [$label]: render failed"; cat "$TMP/warn-restart.err"; ec=1; return 0
  fi
  if ! helm template paigasus "$CHART" "${BASE[@]+"${BASE[@]}"}" --set zones.gateway.enabled=true --set oidc.acknowledgeClientIdAudience=paigasus-console >"$TMP/warn-restart-2.yaml" 2>"$TMP/warn-restart.err"; then
    echo "FAIL [$label]: render failed"; cat "$TMP/warn-restart.err"; ec=1; return 0
  fi
  if ! out="$(python3 -c '
import sys, yaml
key = "paigasus.io/iam-audience-warning"
def deps(path):
    with open(path) as fh:
        docs = [d for d in yaml.safe_load_all(fh) if d]
    return {d["spec"]["template"]["metadata"]["labels"]["app.kubernetes.io/name"]: d for d in docs if d.get("kind") == "Deployment"}
a, b = deps(sys.argv[1]), deps(sys.argv[2])
want = ["gateway-console", "iam-backend", "iam-console"]
problems = []
if sorted(a) != want or sorted(b) != want:
    problems.append("Deployments are " + repr(sorted(a)) + " and " + repr(sorted(b)) + ", want " + repr(want))
else:
    if key not in (a["iam-backend"]["metadata"].get("annotations") or {}):
        problems.append("the first render has no " + key + ", so the row cannot decide anything")
    if key in (b["iam-backend"]["metadata"].get("annotations") or {}):
        problems.append("the acknowledged render still has " + key)
    problems += [n + ": spec.template differs; it must be equal" for n in want if a[n]["spec"]["template"] != b[n]["spec"]["template"]]
print("|".join(problems) if problems else "OK")' "$TMP/warn-restart-1.yaml" "$TMP/warn-restart-2.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

# W10 and W11: a number in a VALUES FILE is a float64. --set gives an int64 or a string.
printf 'oidc:\n  acknowledgeClientIdAudience: 12345\n' >"$TMP/ack-number.yaml"
printf 'oidc:\n  acknowledgeClientIdAudience: 1000000\n' >"$TMP/ack-large-number.yaml"

check_warning "W1 default"               present
check_warning "W2 reuse-values-no-key"   present      --set oidc.acknowledgeClientIdAudience=null
check_warning "W3 explicit-equal"        present      --set oidc.audience=paigasus-console
check_warning "W4 distinct"              absent       --set oidc.audience=api://paigasus
check_warning "W5 acknowledged"          absent       --set oidc.acknowledgeClientIdAudience=paigasus-console
check_warning "W6 bool-true"             present      --set oidc.acknowledgeClientIdAudience=true
check_warning "W7 string-false"          present      --set-string oidc.acknowledgeClientIdAudience=false
check_warning "W8 stale-ack"             present      --set oidc.acknowledgeClientIdAudience=old-client
check_warning "W9 pod-template"          pod-template
check_warning "W10 number-in-file"       absent       --set oidc.clientId=12345 -f "$TMP/ack-number.yaml"
check_warning "W11 large-number-in-file" present      --set-string oidc.clientId=1000000 -f "$TMP/ack-large-number.yaml"
check_warning "W12 case-differs"         present      --set oidc.acknowledgeClientIdAudience=PAIGASUS-CONSOLE
check_warning "W13 gateway-on"           present      --set zones.gateway.enabled=true
check_warning_restart "W14 no-restart"

if [ "$WARNING_ROWS" -lt "$WARNING_ROWS_WANT" ]; then
  echo "FAIL [warning rows]: $WARNING_ROWS warning row(s) ran, want $WARNING_ROWS_WANT"; ec=1
fi

# The NOTES text (SMA-691). No offline helm command prints NOTES: `helm install --dry-run` needs
# a cluster. So a copy of the chart gets a probe. The probe wraps the bytes of NOTES.txt in a
# named template and renders it into a ConfigMap. N0 pins those bytes.
NOTES_ROWS=0
NOTES_ROWS_WANT=7
NOTES_CHART="$TMP/notes-chart"

# check_notes_pin <label>
check_notes_pin() {
  local label="$1" out
  NOTES_ROWS=$((NOTES_ROWS + 1))
  if ! out="$(python3 -c '
import sys
want = ("{{- /* SPDX-License-Identifier: Apache-2.0 */ -}}\n"
        "{{- include \"paigasus.validate\" . -}}\n"
        "{{- include \"paigasus.iamAudienceNotes\" . -}}\n")
with open(sys.argv[1]) as fh:
    got = fh.read()
print("OK" if got == want else "templates/NOTES.txt is " + repr(got) + ", want " + repr(want))' "$CHART/templates/NOTES.txt" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

# check_notes <label> <body|empty> <audience> [helm args...]
check_notes() {
  local label="$1" want="$2" audience="$3"; shift 3
  local out
  NOTES_ROWS=$((NOTES_ROWS + 1))
  if ! helm template paigasus "$NOTES_CHART" "${BASE[@]+"${BASE[@]}"}" "$@" \
      --show-only templates/zz-notes-probe.yaml >"$TMP/notes.yaml" 2>"$TMP/notes.err"; then
    echo "FAIL [$label]: render failed"; cat "$TMP/notes.err"; ec=1; return 0
  fi
  if ! out="$(WANT="$want" AUDIENCE="$audience" python3 -c '
import os, sys, yaml
body = "\n".join([
    "WARNING (SMA-691): the IAM audience equals oidc.clientId, so an ID token passes IAM" + chr(39) + "s audience check.",
    "IAM accepts the audience \"" + os.environ["AUDIENCE"] + "\". An OIDC ID token has the client id as its audience.",
    "IAM refuses a Keycloak ID token by its typ claim (SMA-686). Dex does not set that claim.",
    "Other IdPs are not measured.",
    "Recommended: give the API its own audience and set oidc.audience to it.",
    "Follow the order in docs/ops/RUNBOOK-chart.md section 6, or every session breaks.",
    "If your IdP cannot do this (Dex), set oidc.acknowledgeClientIdAudience to the value of",
    "oidc.clientId to remove this warning.",
])
want = body if os.environ["WANT"] == "body" else ""
with open(sys.argv[1]) as fh:
    docs = [d for d in yaml.safe_load_all(fh) if d]
cms = [d for d in docs if d.get("kind") == "ConfigMap" and d["metadata"]["name"] == "notes-probe"]
if len(cms) != 1:
    print(str(len(cms)) + " notes-probe ConfigMap(s), want 1")
else:
    got = (cms[0].get("data") or {}).get("notes")
    print("OK" if got == want else "NOTES is " + repr(got) + ", want " + repr(want))' "$TMP/notes.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

if cp -R "$CHART" "$NOTES_CHART" \
  && { printf '%s\n' '{{- define "paigasus.notesProbe" -}}' && cat "$CHART/templates/NOTES.txt" \
    && printf '%s\n' '{{- end -}}'; } >"$NOTES_CHART/templates/_zz-notes-probe.tpl" \
  && printf '%s\n' 'apiVersion: v1' 'kind: ConfigMap' 'metadata:' '  name: notes-probe' 'data:' \
    '  notes: {{ include "paigasus.notesProbe" . | quote }}' >"$NOTES_CHART/templates/zz-notes-probe.yaml"; then
  :
else
  echo "FAIL [notes probe]: cannot build the probe chart under $NOTES_CHART"; ec=1
fi

check_notes_pin "N0 pin"
check_notes "N1 default"        body  paigasus-console
check_notes "N2 explicit-equal" body  paigasus-console --set oidc.audience=paigasus-console
check_notes "N3 distinct"       empty paigasus-console --set oidc.audience=api://paigasus
check_notes "N4 acknowledged"   empty paigasus-console --set oidc.acknowledgeClientIdAudience=paigasus-console
check_notes "N5 stale-ack"      body  paigasus-console --set oidc.acknowledgeClientIdAudience=old-client
check_notes "N6 other-client"   body  other-client      --set oidc.clientId=other-client

if [ "$NOTES_ROWS" -lt "$NOTES_ROWS_WANT" ]; then
  echo "FAIL [notes rows]: $NOTES_ROWS notes row(s) ran, want $NOTES_ROWS_WANT"; ec=1
fi

# The console OIDC values (SMA-692). Renders go to a file, as for check_audience.
OIDC_ROWS=0
OIDC_ROWS_WANT=9
API_SCOPES="openid profile email offline_access api://paigasus/access"

# check_console_oidc <label> <scopes|-> <authorization audience|-> [helm args...]
# "-" means the key, and its comment line, must be absent from the whole render.
check_console_oidc() {
  local label="$1" scopes="$2" aud="$3"; shift 3
  local out
  OIDC_ROWS=$((OIDC_ROWS + 1))
  if ! helm template paigasus "$CHART" "${BASE[@]+"${BASE[@]}"}" "$@" >"$TMP/oidc.yaml" 2>"$TMP/oidc.err"; then
    echo "FAIL [$label]: render failed"; cat "$TMP/oidc.err"; ec=1; return 0
  fi
  if ! out="$(SCOPES="$scopes" AUD="$aud" python3 -c '
import os, sys, yaml
want = {"PAIGASUS_OIDC_SCOPES": os.environ["SCOPES"], "PAIGASUS_OIDC_AUTHORIZATION_AUDIENCE": os.environ["AUD"]}
marker = {"PAIGASUS_OIDC_SCOPES": "oidc.scopes is set", "PAIGASUS_OIDC_AUTHORIZATION_AUDIENCE": "oidc.authorizationAudience is set"}
with open(sys.argv[1]) as fh:
    raw = fh.read()
docs = [d for d in yaml.safe_load_all(raw) if d]
cms = [d for d in docs if d.get("kind") == "ConfigMap" and d["metadata"]["name"].endswith("-console-env")]
problems = []
if len(cms) != 1:
    problems.append(str(len(cms)) + " console-env ConfigMap(s), want 1")
else:
    data = cms[0].get("data") or {}
    for key in sorted(want):
        if want[key] == "-":
            if key in raw or marker[key] in raw:
                problems.append(key + " or its comment is in the render, want it absent")
        elif data.get(key) != want[key]:
            problems.append(key + " is " + repr(data.get(key)) + ", want " + repr(want[key]))
print("|".join(problems) if problems else "OK")' "$TMP/oidc.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

# check_console_oidc_restart <label> <scopes|audience>
# The second render changes only the named value. Both console pod templates must differ from
# the first render. The IAM pod template must be equal. The gateway zone is on.
check_console_oidc_restart() {
  local label="$1" mode="$2" out
  local first second
  if [ "$mode" = "scopes" ]; then
    first=(--set zones.gateway.enabled=true)
    second=(--set zones.gateway.enabled=true --set "oidc.scopes=$API_SCOPES")
  else
    first=(--set zones.gateway.enabled=true --set oidc.audience=api://paigasus)
    second=(--set zones.gateway.enabled=true --set oidc.audience=api://paigasus --set oidc.authorizationAudience=api://paigasus)
  fi
  OIDC_ROWS=$((OIDC_ROWS + 1))
  if ! helm template paigasus "$CHART" "${BASE[@]+"${BASE[@]}"}" "${first[@]}" >"$TMP/oidc-restart-1.yaml" 2>"$TMP/oidc-restart.err"; then
    echo "FAIL [$label]: render failed"; cat "$TMP/oidc-restart.err"; ec=1; return 0
  fi
  if ! helm template paigasus "$CHART" "${BASE[@]+"${BASE[@]}"}" "${second[@]}" >"$TMP/oidc-restart-2.yaml" 2>"$TMP/oidc-restart.err"; then
    echo "FAIL [$label]: render failed"; cat "$TMP/oidc-restart.err"; ec=1; return 0
  fi
  if ! out="$(python3 -c '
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
else:
    problems += [n + ": spec.template is equal; it must differ" for n in ("gateway-console", "iam-console") if a[n] == b[n]]
    if a["iam-backend"] != b["iam-backend"]:
        problems.append("iam-backend: spec.template differs; it must be equal")
print("|".join(problems) if problems else "OK")' "$TMP/oidc-restart-1.yaml" "$TMP/oidc-restart-2.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

check_console_oidc "O1 unset"              - -
check_console_oidc "O2 both-set"           "$API_SCOPES" api://paigasus \
  --set "oidc.scopes=$API_SCOPES" --set oidc.audience=api://paigasus --set oidc.authorizationAudience=api://paigasus
check_console_oidc "O3 reuse-values-no-key" - - --set oidc.scopes=null --set oidc.authorizationAudience=null
check_console_oidc "O4 number"             - 123 --set oidc.audience=123 --set oidc.authorizationAudience=123
check_console_oidc_restart "O5 restart-scopes"   scopes
check_console_oidc_restart "O6 restart-audience" audience
# Final fix I1. TAB_SCOPES and NEWLINE_SCOPES hold a raw separator @paigasus/auth's config.ts and
# the chart both now normalize on the SAME explicit class ([\t\n\f\r ]), so the rendered value
# never carries the operator's raw whitespace.
TAB_SCOPES=$'openid\tprofile email offline_access'
NEWLINE_SCOPES=$'openid profile email offline_access\n'
check_console_oidc "O7 tab-scopes"     "openid profile email offline_access" - \
  --set-string "oidc.scopes=$TAB_SCOPES"
check_console_oidc "O8 newline-scopes" "openid profile email offline_access" - \
  --set-string "oidc.scopes=$NEWLINE_SCOPES"
check_console_oidc "O9 whitespace-only-scopes" - - --set-string "oidc.scopes=   "

if [ "$OIDC_ROWS" -lt "$OIDC_ROWS_WANT" ]; then
  echo "FAIL [oidc rows]: $OIDC_ROWS oidc row(s) ran, want $OIDC_ROWS_WANT"; ec=1
fi

# zones.iam.backend.bootstrapAdmins and zones.iam.backend.extraEnv (SMA-697). Renders go to a
# file, as for check_audience. One row per property:
#   B1 default      Neither value renders an entry. The IAM env names are exactly the chart's own.
#   B2 reuse-values-no-key
#                   `--set ...=null` for both keys. The template reads nil. No entry renders.
#   B3 one-admin    IAM_AUTHZ__BOOTSTRAP_ADMINS is the exact figment inline string. The subject of
#                   digits only stays a quoted string. config.rs parses this exact form in
#                   bootstrap_admins_env_in_the_chart_form_parses.
#   B4 two-admins   Two entries, in values order, joined by a comma.
#   B4b padded-issuer
#                   An issuer with spaces renders trimmed: the value the validation compared.
#   B5 extra-env    The extraEnv entries are the LAST entries, in values order, unchanged. The
#                   whole entries are compared, value and valueFrom included.
#   B6 reserved     With every optional chart entry on, the chart's own IAM env names EQUAL
#                   paigasus.iamReservedEnv, so the extraEnv refusal knows every chart name.
#   B7a, B7b restart-scope
#                   Each value, alone, changes the IAM pod template and no console pod template.
# A fourth row counter reds the script when a B row call line is deleted.
BOOT_ROWS=0
BOOT_ROWS_WANT=9
ISS=https://idp.example.test/realms/paigasus
ADMIN0=zones.iam.backend.bootstrapAdmins[0]
ADMIN1=zones.iam.backend.bootstrapAdmins[1]
EXTRA0=zones.iam.backend.extraEnv[0]
EXTRA1=zones.iam.backend.extraEnv[1]
CHART_NAMES="IAM_HTTP_ADDR IAM_GRPC_ADDR IAM_MIGRATION__LOCK_WAIT_SECS IAM_DATABASE_URL IAM_AUTHN__ISSUERS IAM_API_KEYS__PEPPER"

# check_boot <label> <want admins value or -> <want extra names or -> <want chart names> [helm args...]
check_boot() {
  local label="$1" admins="$2" extra="$3" names="$4"; shift 4
  local out
  BOOT_ROWS=$((BOOT_ROWS + 1))
  if ! helm template paigasus "$CHART" "${BASE[@]+"${BASE[@]}"}" "$@" >"$TMP/boot.yaml" 2>"$TMP/boot.err"; then
    echo "FAIL [$label]: render failed"; cat "$TMP/boot.err"; ec=1; return 0
  fi
  if ! out="$(ADMINS="$admins" EXTRA="$extra" NAMES="$names" EXTRA_JSON="${EXTRA_JSON:-}" python3 -c '
import json, os, sys, yaml
with open(sys.argv[1]) as fh:
    docs = [d for d in yaml.safe_load_all(fh) if d]
problems = []
deps = [d for d in docs if d.get("kind") == "Deployment"
        and d["spec"]["template"]["metadata"]["labels"].get("app.kubernetes.io/name") == "iam-backend"]
if len(deps) != 1:
    problems.append(str(len(deps)) + " iam-backend Deployment(s), want 1")
else:
    env = deps[0]["spec"]["template"]["spec"]["containers"][0].get("env") or []
    extra = [] if os.environ["EXTRA"] == "-" else os.environ["EXTRA"].split()
    own = env[:len(env) - len(extra)] if extra else env
    got_extra = [e.get("name") for e in env[len(own):]]
    if got_extra != extra:
        problems.append("the last env names are " + repr(got_extra) + ", want " + repr(extra))
    elif os.environ.get("EXTRA_JSON"):
        want_entries = json.loads(os.environ["EXTRA_JSON"])
        if env[len(own):] != want_entries:
            problems.append("the extraEnv entries are " + repr(env[len(own):]) + ", want " + repr(want_entries))
    admins = [e for e in own if e.get("name") == "IAM_AUTHZ__BOOTSTRAP_ADMINS"]
    if os.environ["ADMINS"] == "-":
        if admins:
            problems.append("IAM_AUTHZ__BOOTSTRAP_ADMINS renders; want it absent")
    elif len(admins) != 1 or admins[0].get("value") != os.environ["ADMINS"]:
        problems.append("IAM_AUTHZ__BOOTSTRAP_ADMINS is " + repr([a.get("value") for a in admins]) + ", want " + repr(os.environ["ADMINS"]))
    if [e.get("name") for e in own] != os.environ["NAMES"].split():
        problems.append("the chart env names are " + repr([e.get("name") for e in own]) + ", want " + repr(os.environ["NAMES"].split()))
print("|".join(problems) if problems else "OK")' "$TMP/boot.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

# check_boot_reserved <label>: the chart's own names, with every optional entry on (the CA bundle,
# one admin, DPoP since SMA-700, history conditions since SMA-753, gRPC TLS since SMA-972, and agent
# grants since SMA-1073),
# equal the paigasus.iamReservedEnv list. The list is read from the template file, not copied here.
check_boot_reserved() {
  local label="$1" reserved
  BOOT_ROWS=$((BOOT_ROWS + 1))
  reserved="$(sed -n '/define "paigasus.iamReservedEnv"/{n;p;}' "$CHART/templates/_iam-backend.tpl")"
  if [ -z "$reserved" ]; then
    echo "FAIL [$label]: cannot read paigasus.iamReservedEnv"; ec=1; return 0
  fi
  BOOT_ROWS=$((BOOT_ROWS - 1))
  check_boot "$label" "[{issuer=\"$ISS\",subject=\"s\"}]" - "$reserved" \
    --set oidc.caBundle.existingConfigMap=idp-ca --set "$ADMIN0.issuer=$ISS" --set "$ADMIN0.subject=s" \
    --set zones.iam.backend.dpop.enabled=true --set 'zones.iam.backend.dpop.forwardedBaseUrls[0]=https://gw.example.test' \
    --set zones.iam.backend.toolPolicies.historyConditions=true \
    --set zones.iam.backend.agentGrants.enabled=true \
    --set zones.iam.backend.grpcTls.existingSecret=iam-grpc-tls
}

# check_boot_restart <label> [helm args...]: the args change the IAM pod template only.
check_boot_restart() {
  local label="$1" out; shift
  BOOT_ROWS=$((BOOT_ROWS + 1))
  if ! helm template paigasus "$CHART" "${BASE[@]+"${BASE[@]}"}" --set zones.gateway.enabled=true >"$TMP/boot-1.yaml" 2>"$TMP/boot.err" \
    || ! helm template paigasus "$CHART" "${BASE[@]+"${BASE[@]}"}" --set zones.gateway.enabled=true "$@" >"$TMP/boot-2.yaml" 2>>"$TMP/boot.err"; then
    echo "FAIL [$label]: render failed"; cat "$TMP/boot.err"; ec=1; return 0
  fi
  if ! out="$(python3 -c '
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
elif a["iam-backend"] == b["iam-backend"]:
    problems.append("iam-backend: spec.template is equal; it must differ")
problems += [n + ": spec.template differs; it must be equal" for n in ("gateway-console", "iam-console") if n in a and n in b and a[n] != b[n]]
print("|".join(problems) if problems else "OK")' "$TMP/boot-1.yaml" "$TMP/boot-2.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

check_boot "B1 default"             - - "$CHART_NAMES"
check_boot "B2 reuse-values-no-key" - - "$CHART_NAMES" \
  --set zones.iam.backend.bootstrapAdmins=null --set zones.iam.backend.extraEnv=null
check_boot "B3 one-admin" "[{issuer=\"$ISS\",subject=\"392488538992280259\"}]" - \
  "$CHART_NAMES IAM_AUTHZ__BOOTSTRAP_ADMINS" \
  --set "$ADMIN0.issuer=$ISS" --set-string "$ADMIN0.subject=392488538992280259"
check_boot "B4 two-admins" "[{issuer=\"$ISS\",subject=\"a\"},{issuer=\"$ISS\",subject=\"b\"}]" - \
  "$CHART_NAMES IAM_AUTHZ__BOOTSTRAP_ADMINS" \
  --set "$ADMIN0.issuer=$ISS" --set "$ADMIN0.subject=a" --set "$ADMIN1.issuer=$ISS" --set "$ADMIN1.subject=b"
EXTRA_JSON='[{"name": "RUST_LOG", "value": "paigasus_iam=debug,info"}, {"name": "PAIGASUS_PROBE", "valueFrom": {"fieldRef": {"fieldPath": "metadata.name"}}}]' \
check_boot "B5 extra-env" - "RUST_LOG PAIGASUS_PROBE" "$CHART_NAMES" \
  --set "$EXTRA0.name=RUST_LOG" --set "$EXTRA0.value=paigasus_iam=debug\,info" \
  --set "$EXTRA1.name=PAIGASUS_PROBE" --set "$EXTRA1.valueFrom.fieldRef.fieldPath=metadata.name"
check_boot "B4b padded-issuer" "[{issuer=\"$ISS\",subject=\"a\"}]" - \
  "$CHART_NAMES IAM_AUTHZ__BOOTSTRAP_ADMINS" \
  --set-string "$ADMIN0.issuer= $ISS " --set "$ADMIN0.subject=a"
check_boot_reserved "B6 reserved"
check_boot_restart "B7a restart-scope-admins" --set "$ADMIN0.issuer=$ISS" --set "$ADMIN0.subject=s"
check_boot_restart "B7b restart-scope-extra-env" --set "$EXTRA0.name=RUST_LOG" --set "$EXTRA0.value=info"

if [ "$BOOT_ROWS" -lt "$BOOT_ROWS_WANT" ]; then
  echo "FAIL [bootstrap rows]: $BOOT_ROWS bootstrap row(s) ran, want $BOOT_ROWS_WANT"; ec=1
fi

# oidc.idTokenMarkerClaims (SMA-703). Renders go to a file, as for check_audience. One row per
# property:
#   M1 default      IAM_AUTHN__ISSUERS is the value from before SMA-703, and the
#                   "oidc.idTokenMarkerClaims is set" comment line is absent.
#   M2 reuse-values-no-key
#                   `--set oidc.idTokenMarkerClaims=null` on this chart. Helm deletes the key
#                   and dig gives the default, so this row does NOT reach the nil guard in
#                   paigasus.validateClaimNameList. The value does not change (spec T20).
#   M3 set          The Zitadel recipe. Each name is quoted with %q, in values order, after the
#                   audiences. config.rs parses this exact form in
#                   issuers_env_in_the_chart_form_parses_id_token_marker_claims.
#   M4 empty-list-in-file
#                   `idTokenMarkerClaims: []` in a values file renders no key. This is a rollback
#                   form. `--set oidc.idTokenMarkerClaims={}` is NOT one: helm makes it [""], and
#                   refusals.sh refuses it.
#   M5 with-audience
#                   Runbook option 1: oidc.audience is a Zitadel project id of digits only. The
#                   audience stays a quoted string, and the names follow it.
#   M6 restart-scope
#                   A change of the value changes the IAM pod template and no console pod template.
#   M7 empty-list-set-json
#                   `--set-json 'oidc.idTokenMarkerClaims=[]'` renders the default value. It is
#                   the removal form that the runbook gives for --reuse-values.
#   M8 reuse-values-nil-guard
#                   A copy of the chart without the idTokenMarkerClaims key in values.yaml, and
#                   `--set oidc.idTokenMarkerClaims=null`. This is a release from before SMA-703
#                   with --reuse-values. Helm keeps a nil value, so the row reaches the nil guard
#                   in paigasus.validateClaimNameList. The render must succeed with the
#                   default value.
# A sixth row counter reds the script when an M row call line is deleted.
MARKER_ROWS=0
MARKER_ROWS_WANT=8

# check_markers <label> <want suffix or -> <want audience> <present|absent> [helm args...]
# The fourth argument is the state of the "oidc.idTokenMarkerClaims is set" YAML comment line.
# MARKERS_CHART, when set, is the chart directory to render instead of $CHART.
check_markers() {
  local label="$1" suffix="$2" audience="$3" comment="$4"; shift 4
  local out
  MARKER_ROWS=$((MARKER_ROWS + 1))
  if ! helm template paigasus "${MARKERS_CHART:-$CHART}" "${BASE[@]+"${BASE[@]}"}" "$@" >"$TMP/markers.yaml" 2>"$TMP/markers.err"; then
    echo "FAIL [$label]: render failed"; cat "$TMP/markers.err"; ec=1; return 0
  fi
  if ! out="$(SUFFIX="$suffix" AUDIENCE="$audience" COMMENT="$comment" python3 -c '
import os, sys, yaml
suffix = "" if os.environ["SUFFIX"] == "-" else os.environ["SUFFIX"]
want = "[{issuer=\"https://idp.example.test/realms/paigasus\",audiences=[\"" + os.environ["AUDIENCE"] + "\"]" + suffix + "}]"
line = "            # oidc.idTokenMarkerClaims is set: IAM refuses a token that carries one of these claims."
with open(sys.argv[1]) as fh:
    raw = fh.read()
docs = [d for d in yaml.safe_load_all(raw) if d]
problems = []
deps = [d for d in docs if d.get("kind") == "Deployment"
        and d["spec"]["template"]["metadata"]["labels"].get("app.kubernetes.io/name") == "iam-backend"]
if len(deps) != 1:
    problems.append(str(len(deps)) + " iam-backend Deployment(s), want 1")
else:
    env = deps[0]["spec"]["template"]["spec"]["containers"][0].get("env") or []
    issuers = [e for e in env if e.get("name") == "IAM_AUTHN__ISSUERS"]
    if len(issuers) != 1:
        problems.append(str(len(issuers)) + " IAM_AUTHN__ISSUERS entries, want 1")
    elif issuers[0].get("value") != want:
        problems.append("IAM_AUTHN__ISSUERS is " + repr(issuers[0].get("value")) + ", want " + repr(want))
count = raw.splitlines().count(line)
if os.environ["COMMENT"] == "present" and count != 1:
    problems.append("the oidc.idTokenMarkerClaims comment line renders " + str(count) + " time(s), want 1")
if os.environ["COMMENT"] == "absent" and count != 0:
    problems.append("the oidc.idTokenMarkerClaims comment line renders " + str(count) + " time(s), want 0")
print("|".join(problems) if problems else "OK")' "$TMP/markers.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

# check_markers_restart <label>: the value changes the IAM pod template only. It reuses
# check_boot_restart. The row counts in the M counter and also in the B counter, because that
# function counts it as a B row. The B-row floor check runs before the M rows, so this row is not
# in the B total that it checks.
check_markers_restart() {
  local label="$1"
  MARKER_ROWS=$((MARKER_ROWS + 1))
  check_boot_restart "$label" --set 'oidc.idTokenMarkerClaims={at_hash,azp}'
}

printf 'oidc:\n  idTokenMarkerClaims: []\n' >"$TMP/markers-empty.yaml"
printf 'oidc:\n  audience: "393381921683406851"\n  idTokenMarkerClaims: ["at_hash", "azp"]\n' >"$TMP/markers-zitadel.yaml"
ZITADEL_SUFFIX=',id_token_marker_claims=["at_hash","azp"]'

# M8 chart copy: no idTokenMarkerClaims key in values.yaml. The copy goes in $TMP, which the EXIT
# trap removes. The script reds when the copy still has the key after the sed.
cp -R "$CHART" "$TMP/chart-no-markers"
if ! grep -q '^  idTokenMarkerClaims:' "$TMP/chart-no-markers/values.yaml"; then
  echo "FAIL [M8 setup]: values.yaml has no idTokenMarkerClaims line to remove"; ec=1
fi
# Remove the key line and the comment lines that follow it, up to the next key (scopes).
sed -e '/^  idTokenMarkerClaims:/,/^  scopes:/{/^  scopes:/!d;}' "$TMP/chart-no-markers/values.yaml" >"$TMP/values-no-markers.yaml"
cp "$TMP/values-no-markers.yaml" "$TMP/chart-no-markers/values.yaml"
# Match the key line only: the comment of oidc.accessTokenRequiredClaims names this key too (SMA-731).
if grep -q '^  idTokenMarkerClaims:' "$TMP/chart-no-markers/values.yaml"; then
  echo "FAIL [M8 setup]: the chart copy still has idTokenMarkerClaims in values.yaml"; ec=1
fi

check_markers "M1 default"               -                 paigasus-console   absent
check_markers "M2 reuse-values-no-key"   -                 paigasus-console   absent  --set oidc.idTokenMarkerClaims=null
check_markers "M3 set"                   "$ZITADEL_SUFFIX" paigasus-console   present --set 'oidc.idTokenMarkerClaims={at_hash,azp}'
check_markers "M4 empty-list-in-file"    -                 paigasus-console   absent  -f "$TMP/markers-empty.yaml"
check_markers "M5 with-audience"         "$ZITADEL_SUFFIX" 393381921683406851 present -f "$TMP/markers-zitadel.yaml"
check_markers_restart "M6 restart-scope"
check_markers "M7 empty-list-set-json"   -                 paigasus-console   absent  --set-json 'oidc.idTokenMarkerClaims=[]'
MARKERS_CHART="$TMP/chart-no-markers" \
check_markers "M8 reuse-values-nil-guard" -                paigasus-console   absent  --set oidc.idTokenMarkerClaims=null

if [ "$MARKER_ROWS" -lt "$MARKER_ROWS_WANT" ]; then
  echo "FAIL [marker rows]: $MARKER_ROWS marker row(s) ran, want $MARKER_ROWS_WANT"; ec=1
fi

# oidc.accessTokenRequiredClaims (SMA-731). Renders go to a file, as for check_markers. One row per
# property:
#   R1 default      IAM_AUTHN__ISSUERS is the value from before SMA-731, and the
#                   "oidc.accessTokenRequiredClaims is set" comment line is absent.
#   R2 reuse-values-no-key
#                   `--set oidc.accessTokenRequiredClaims=null` on this chart. Helm deletes the key,
#                   and dig gives the default. The value does not change.
#   R3 set          The Zitadel recipe ["jti"], quoted with %q, after the audiences. config.rs
#                   parses this exact form in
#                   issuers_env_in_the_chart_form_parses_access_token_required_claims.
#   R4 both-lists   Both lists set (the runbook recipe for Zitadel). The marker list comes first,
#                   then the required list, and both comment lines render.
#   R5 empty-list-set-json
#                   `--set-json 'oidc.accessTokenRequiredClaims=[]'` renders the default value. It
#                   is the removal form that the runbook gives for --reuse-values.
#   R6 restart-scope
#                   A change of the value changes the IAM pod template and no console pod template.
#   R7 reuse-values-nil-guard
#                   A copy of the chart without the two claim-list keys in values.yaml, and both
#                   values set to null. This is a release from before SMA-703 with --reuse-values.
#                   Helm keeps the nil values, so the row reaches the nil guards of
#                   paigasus.validateClaimNameList and paigasus.validateClaimListOverlap.
#   R8 nil-markers-with-required
#                   The same chart copy, oidc.idTokenMarkerClaims=null and the required list set.
#                   The overlap check reads the nil marker list as [] (Review Focus 4).
# A row counter reds the script when an R row call line is deleted.
REQUIRED_ROWS=0
REQUIRED_ROWS_WANT=8

# check_required <label> <want suffix or -> <marker comment present|absent>
#                <required comment present|absent> [helm args...]
# REQUIRED_CHART, when set, is the chart directory to render instead of $CHART.
check_required() {
  local label="$1" suffix="$2" markers="$3" required="$4"; shift 4
  local out
  REQUIRED_ROWS=$((REQUIRED_ROWS + 1))
  if ! helm template paigasus "${REQUIRED_CHART:-$CHART}" "${BASE[@]+"${BASE[@]}"}" "$@" >"$TMP/required.yaml" 2>"$TMP/required.err"; then
    echo "FAIL [$label]: render failed"; cat "$TMP/required.err"; ec=1; return 0
  fi
  if ! out="$(SUFFIX="$suffix" MARKERS="$markers" REQUIRED="$required" python3 -c '
import os, sys, yaml
suffix = "" if os.environ["SUFFIX"] == "-" else os.environ["SUFFIX"]
want = "[{issuer=\"https://idp.example.test/realms/paigasus\",audiences=[\"paigasus-console\"]" + suffix + "}]"
comments = {
    "MARKERS": "            # oidc.idTokenMarkerClaims is set: IAM refuses a token that carries one of these claims.",
    "REQUIRED": "            # oidc.accessTokenRequiredClaims is set: IAM refuses a token that lacks one of these claims.",
}
with open(sys.argv[1]) as fh:
    raw = fh.read()
docs = [d for d in yaml.safe_load_all(raw) if d]
problems = []
deps = [d for d in docs if d.get("kind") == "Deployment"
        and d["spec"]["template"]["metadata"]["labels"].get("app.kubernetes.io/name") == "iam-backend"]
if len(deps) != 1:
    problems.append(str(len(deps)) + " iam-backend Deployment(s), want 1")
else:
    env = deps[0]["spec"]["template"]["spec"]["containers"][0].get("env") or []
    issuers = [e for e in env if e.get("name") == "IAM_AUTHN__ISSUERS"]
    if len(issuers) != 1:
        problems.append(str(len(issuers)) + " IAM_AUTHN__ISSUERS entries, want 1")
    elif issuers[0].get("value") != want:
        problems.append("IAM_AUTHN__ISSUERS is " + repr(issuers[0].get("value")) + ", want " + repr(want))
for name, line in comments.items():
    count = raw.splitlines().count(line)
    want_count = 1 if os.environ[name] == "present" else 0
    if count != want_count:
        problems.append("the " + name.lower() + " comment line renders " + str(count) + " time(s), want " + str(want_count))
print("|".join(problems) if problems else "OK")' "$TMP/required.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

# check_required_restart <label>: the value changes the IAM pod template only. It reuses
# check_boot_restart, so it also counts as a B row; the B floor check ran above, as for M6.
check_required_restart() {
  local label="$1"
  REQUIRED_ROWS=$((REQUIRED_ROWS + 1))
  check_boot_restart "$label" --set 'oidc.accessTokenRequiredClaims={jti}'
}

printf 'oidc:\n  idTokenMarkerClaims: ["at_hash", "azp"]\n  accessTokenRequiredClaims: ["jti"]\n' >"$TMP/required-both.yaml"
REQUIRED_SUFFIX=',access_token_required_claims=["jti"]'
BOTH_SUFFIX=',id_token_marker_claims=["at_hash","azp"],access_token_required_claims=["jti"]'

# R7/R8 chart copy: no idTokenMarkerClaims and no accessTokenRequiredClaims key in values.yaml.
# The copy goes in $TMP, which the EXIT trap removes. The script reds when a key stays.
cp -R "$CHART" "$TMP/chart-no-claim-lists"
if ! grep -q '^  accessTokenRequiredClaims:' "$TMP/chart-no-claim-lists/values.yaml"; then
  echo "FAIL [R7 setup]: values.yaml has no accessTokenRequiredClaims line to remove"; ec=1
fi
# Remove each key line and the comment lines that follow it, up to the next key.
sed -e '/^  idTokenMarkerClaims:/,/^  scopes:/{/^  scopes:/!d;}' \
  -e '/^  accessTokenRequiredClaims:/,/^  authorizationAudience:/{/^  authorizationAudience:/!d;}' \
  "$TMP/chart-no-claim-lists/values.yaml" >"$TMP/values-no-claim-lists.yaml"
cp "$TMP/values-no-claim-lists.yaml" "$TMP/chart-no-claim-lists/values.yaml"
if grep -q '^  idTokenMarkerClaims:\|^  accessTokenRequiredClaims:' "$TMP/chart-no-claim-lists/values.yaml"; then
  echo "FAIL [R7 setup]: the chart copy still has a claim-list key in values.yaml"; ec=1
fi

check_required "R1 default"                   -                  absent  absent
check_required "R2 reuse-values-no-key"       -                  absent  absent  --set oidc.accessTokenRequiredClaims=null
check_required "R3 set"                       "$REQUIRED_SUFFIX" absent  present --set 'oidc.accessTokenRequiredClaims={jti}'
check_required "R4 both-lists"                "$BOTH_SUFFIX"     present present -f "$TMP/required-both.yaml"
check_required "R5 empty-list-set-json"       -                  absent  absent  --set-json 'oidc.accessTokenRequiredClaims=[]'
check_required_restart "R6 restart-scope"
REQUIRED_CHART="$TMP/chart-no-claim-lists" \
check_required "R7 reuse-values-nil-guard"    -                  absent  absent \
  --set oidc.idTokenMarkerClaims=null --set oidc.accessTokenRequiredClaims=null
REQUIRED_CHART="$TMP/chart-no-claim-lists" \
check_required "R8 nil-markers-with-required" "$REQUIRED_SUFFIX" absent  present \
  --set oidc.idTokenMarkerClaims=null --set 'oidc.accessTokenRequiredClaims={jti}'

if [ "$REQUIRED_ROWS" -lt "$REQUIRED_ROWS_WANT" ]; then
  echo "FAIL [required rows]: $REQUIRED_ROWS required row(s) ran, want $REQUIRED_ROWS_WANT"; ec=1
fi

# zones.iam.backend.dpop (SMA-700). Renders go to a file, as for check_boot. One row per property:
#   D1 default      No DPoP env renders.
#   D2 on           IAM_AUTHN__DPOP__ENABLED is "true", and IAM_AUTHN__DPOP__FORWARDED_BASE_URLS is
#                   the exact figment inline string. config.rs parses this form in
#                   dpop_env_in_the_chart_form_parses.
#   D3 reuse-values-no-key
#                   `--set zones.iam.backend.dpop=null`. No entry renders.
#   D4 off-with-urls
#                   A URL list with enabled false. No entry renders.
#   D5 restart-scope
#                   Turning DPoP on changes the IAM pod template and no console pod template.
# A row counter reds the script when a D row call line is deleted.
DPOP_ROWS=0
DPOP_ROWS_WANT=5
DPOP=zones.iam.backend.dpop

# check_dpop <label> <want FORWARDED_BASE_URLS value or -> [helm args...]
check_dpop() {
  local label="$1" urls="$2"; shift 2
  local out
  DPOP_ROWS=$((DPOP_ROWS + 1))
  if ! helm template paigasus "$CHART" "${BASE[@]+"${BASE[@]}"}" "$@" >"$TMP/dpop.yaml" 2>"$TMP/dpop.err"; then
    echo "FAIL [$label]: render failed"; cat "$TMP/dpop.err"; ec=1; return 0
  fi
  if ! out="$(URLS="$urls" python3 -c '
import os, sys, yaml
with open(sys.argv[1]) as fh:
    docs = [d for d in yaml.safe_load_all(fh) if d]
problems = []
deps = [d for d in docs if d.get("kind") == "Deployment"
        and d["spec"]["template"]["metadata"]["labels"].get("app.kubernetes.io/name") == "iam-backend"]
if len(deps) != 1:
    problems.append(str(len(deps)) + " iam-backend Deployment(s), want 1")
else:
    env = {e.get("name"): e.get("value") for e in deps[0]["spec"]["template"]["spec"]["containers"][0].get("env") or []}
    names = ("IAM_AUTHN__DPOP__ENABLED", "IAM_AUTHN__DPOP__FORWARDED_BASE_URLS")
    if os.environ["URLS"] == "-":
        problems += [name + " renders; want it absent" for name in names if name in env]
    else:
        if env.get(names[0]) != "true":
            problems.append(names[0] + " is " + repr(env.get(names[0])) + ", want \"true\"")
        if env.get(names[1]) != os.environ["URLS"]:
            problems.append(names[1] + " is " + repr(env.get(names[1])) + ", want " + repr(os.environ["URLS"]))
print("|".join(problems) if problems else "OK")' "$TMP/dpop.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

# check_dpop_restart <label>: DPoP on changes the IAM pod template only. It reuses
# check_boot_restart, so it also counts as a B row; the B floor check ran above, as for M6.
check_dpop_restart() {
  local label="$1"
  DPOP_ROWS=$((DPOP_ROWS + 1))
  check_boot_restart "$label" --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=https://gw.example.test"
}

check_dpop "D1 default"             -
check_dpop "D2 on"                  '["https://gw.example.test","https://edge.example.test/api"]' \
  --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=https://gw.example.test" --set "$DPOP.forwardedBaseUrls[1]=https://edge.example.test/api"
check_dpop "D3 reuse-values-no-key" - --set "$DPOP=null"
check_dpop "D4 off-with-urls"       - --set "$DPOP.forwardedBaseUrls[0]=https://gw.example.test"
check_dpop_restart "D5 restart-scope"

if [ "$DPOP_ROWS" -lt "$DPOP_ROWS_WANT" ]; then
  echo "FAIL [dpop rows]: $DPOP_ROWS dpop row(s) ran, want $DPOP_ROWS_WANT"; ec=1
fi

# zones.iam.backend.toolPolicies.historyConditions (SMA-753 P13). One row per property:
#   H1 default      No IAM_TOOL_POLICIES__HISTORY_CONDITIONS entry renders.
#   H2 on           The entry is "true".
#   H3 reuse-values-no-key
#                   `--set zones.iam.backend.toolPolicies=null`. No entry renders.
# A row counter reds the script when an H row call line is deleted.
HIST_ROWS=0
HIST_ROWS_WANT=3
HIST=zones.iam.backend.toolPolicies

# check_hist <label> <want "true" or -> [helm args...]
check_hist() {
  local label="$1" want="$2" out; shift 2
  HIST_ROWS=$((HIST_ROWS + 1))
  if ! helm template paigasus "$CHART" "${BASE[@]+"${BASE[@]}"}" "$@" >"$TMP/hist.yaml" 2>"$TMP/hist.err"; then
    echo "FAIL [$label]: render failed"; cat "$TMP/hist.err"; ec=1; return 0
  fi
  if ! out="$(WANT="$want" python3 -c '
import os, sys, yaml
with open(sys.argv[1]) as fh:
    docs = [d for d in yaml.safe_load_all(fh) if d]
problems = []
deps = [d for d in docs if d.get("kind") == "Deployment"
        and d["spec"]["template"]["metadata"]["labels"].get("app.kubernetes.io/name") == "iam-backend"]
if len(deps) != 1:
    problems.append(str(len(deps)) + " iam-backend Deployment(s), want 1")
else:
    env = {e.get("name"): e.get("value") for e in deps[0]["spec"]["template"]["spec"]["containers"][0].get("env") or []}
    name = "IAM_TOOL_POLICIES__HISTORY_CONDITIONS"
    if os.environ["WANT"] == "-":
        if name in env:
            problems.append(name + " renders; want it absent")
    elif env.get(name) != "true":
        problems.append(name + " is " + repr(env.get(name)) + ", want \"true\"")
print("|".join(problems) if problems else "OK")' "$TMP/hist.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

check_hist "H1 default"             -
check_hist "H2 on"                  true --set "$HIST.historyConditions=true"
check_hist "H3 reuse-values-no-key" -    --set "$HIST=null"

if [ "$HIST_ROWS" -lt "$HIST_ROWS_WANT" ]; then
  echo "FAIL [history rows]: $HIST_ROWS history row(s) ran, want $HIST_ROWS_WANT"; ec=1
fi

# zones.iam.backend.agentGrants.enabled (SMA-1073). One row per property:
#   G1 default      No IAM_AUTHZ__AGENT_GRANTS_ENABLED entry renders.
#   G2 on           The entry is "true".
#   G3 reuse-values-no-key
#                   `--set zones.iam.backend.agentGrants=null`. No entry renders.
# A row counter reds the script when a G row call line is deleted.
AGRANT_ROWS=0
AGRANT_ROWS_WANT=3
AGRANT=zones.iam.backend.agentGrants

# check_agrant <label> <want "true" or -> [helm args...]
check_agrant() {
  local label="$1" want="$2" out; shift 2
  AGRANT_ROWS=$((AGRANT_ROWS + 1))
  if ! helm template paigasus "$CHART" "${BASE[@]+"${BASE[@]}"}" "$@" >"$TMP/agrant.yaml" 2>"$TMP/agrant.err"; then
    echo "FAIL [$label]: render failed"; cat "$TMP/agrant.err"; ec=1; return 0
  fi
  if ! out="$(WANT="$want" python3 -c '
import os, sys, yaml
with open(sys.argv[1]) as fh:
    docs = [d for d in yaml.safe_load_all(fh) if d]
problems = []
deps = [d for d in docs if d.get("kind") == "Deployment"
        and d["spec"]["template"]["metadata"]["labels"].get("app.kubernetes.io/name") == "iam-backend"]
if len(deps) != 1:
    problems.append(str(len(deps)) + " iam-backend Deployment(s), want 1")
else:
    env = {e.get("name"): e.get("value") for e in deps[0]["spec"]["template"]["spec"]["containers"][0].get("env") or []}
    name = "IAM_AUTHZ__AGENT_GRANTS_ENABLED"
    if os.environ["WANT"] == "-":
        if name in env:
            problems.append(name + " renders; want it absent")
    elif env.get(name) != "true":
        problems.append(name + " is " + repr(env.get(name)) + ", want \"true\"")
print("|".join(problems) if problems else "OK")' "$TMP/agrant.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

check_agrant "G1 default"             -
check_agrant "G2 on"                  true --set "$AGRANT.enabled=true"
check_agrant "G3 reuse-values-no-key" -    --set "$AGRANT=null"

if [ "$AGRANT_ROWS" -lt "$AGRANT_ROWS_WANT" ]; then
  echo "FAIL [agent-grants rows]: $AGRANT_ROWS agent-grants row(s) ran, want $AGRANT_ROWS_WANT"; ec=1
fi

# oidc.assumeEmailVerified (SMA-930). One row per property:
#   V1 default      IAM_AUTHN__ISSUERS has no assume_email_verified.
#   V2 on           `--set oidc.assumeEmailVerified=true` adds ,assume_email_verified=true to the
#                   issuer entry, after the audiences.
#   V3 reuse-values-no-key
#                   A copy of the chart without the key in values.yaml, as row M8 does. The render
#                   is the same as the default. dig gives false.
#   V4 explicit-false
#                   `--set oidc.assumeEmailVerified=false` renders the default value.
# A row counter reds the script when a row call line is deleted.
ASSUME_ROWS=0
ASSUME_ROWS_WANT=4

# check_assume <label> <want suffix or -> [helm args...]
# ASSUME_CHART, when set, is the chart directory to render instead of $CHART.
check_assume() {
  local label="$1" suffix="$2"; shift 2
  local out
  ASSUME_ROWS=$((ASSUME_ROWS + 1))
  if ! helm template paigasus "${ASSUME_CHART:-$CHART}" "${BASE[@]+"${BASE[@]}"}" "$@" >"$TMP/assume.yaml" 2>"$TMP/assume.err"; then
    echo "FAIL [$label]: render failed"; cat "$TMP/assume.err"; ec=1; return 0
  fi
  if ! out="$(SUFFIX="$suffix" python3 -c '
import os, sys, yaml
suffix = "" if os.environ["SUFFIX"] == "-" else os.environ["SUFFIX"]
want = "[{issuer=\"https://idp.example.test/realms/paigasus\",audiences=[\"paigasus-console\"]" + suffix + "}]"
with open(sys.argv[1]) as fh:
    docs = [d for d in yaml.safe_load_all(fh) if d]
problems = []
deps = [d for d in docs if d.get("kind") == "Deployment"
        and d["spec"]["template"]["metadata"]["labels"].get("app.kubernetes.io/name") == "iam-backend"]
if len(deps) != 1:
    problems.append(str(len(deps)) + " iam-backend Deployment(s), want 1")
else:
    env = deps[0]["spec"]["template"]["spec"]["containers"][0].get("env") or []
    issuers = [e for e in env if e.get("name") == "IAM_AUTHN__ISSUERS"]
    if len(issuers) != 1:
        problems.append(str(len(issuers)) + " IAM_AUTHN__ISSUERS entries, want 1")
    elif issuers[0].get("value") != want:
        problems.append("IAM_AUTHN__ISSUERS is " + repr(issuers[0].get("value")) + ", want " + repr(want))
print("|".join(problems) if problems else "OK")' "$TMP/assume.yaml" 2>&1)"; then
    echo "FAIL [$label]: the checker failed"; printf '%s\n' "$out"; ec=1; return 0
  fi
  if [ "$out" = "OK" ]; then echo "  ok [$label]"; else echo "FAIL [$label]: $out"; ec=1; fi
}

# V3 chart copy: no assumeEmailVerified key in values.yaml. The copy goes in $TMP.
cp -R "$CHART" "$TMP/chart-no-assume"
if ! grep -q '^  assumeEmailVerified:' "$TMP/chart-no-assume/values.yaml"; then
  echo "FAIL [V3 setup]: values.yaml has no assumeEmailVerified line to remove"; ec=1
fi
# Remove the key line and the comment lines that follow it, up to the next key (existingSecret).
sed -e '/^  assumeEmailVerified:/,/^  existingSecret:/{/^  existingSecret:/!d;}' \
  "$TMP/chart-no-assume/values.yaml" >"$TMP/values-no-assume.yaml"
cp "$TMP/values-no-assume.yaml" "$TMP/chart-no-assume/values.yaml"
if grep -q '^  assumeEmailVerified:' "$TMP/chart-no-assume/values.yaml"; then
  echo "FAIL [V3 setup]: the chart copy still has assumeEmailVerified in values.yaml"; ec=1
fi

check_assume "V1 default"               -
check_assume "V2 on"                    ',assume_email_verified=true' --set oidc.assumeEmailVerified=true
ASSUME_CHART="$TMP/chart-no-assume" \
check_assume "V3 reuse-values-no-key"   -
check_assume "V4 explicit-false"        -                             --set oidc.assumeEmailVerified=false

if [ "$ASSUME_ROWS" -lt "$ASSUME_ROWS_WANT" ]; then
  echo "FAIL [assume rows]: $ASSUME_ROWS assume row(s) ran, want $ASSUME_ROWS_WANT"; ec=1
fi

if [ "$ec" -eq 0 ]; then echo "== chart env OK =="; fi
exit "$ec"
