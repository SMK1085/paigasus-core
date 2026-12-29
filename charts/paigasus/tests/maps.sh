#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# The zone map and the service map must carry EXACTLY the enabled zones — no more, no less. The
# "no more" half is its own assertion because the key-set comparison in the gate compares sets
# that all derive from one `range`, so it cannot catch a value written outside that range.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CHART="$(cd "$HERE/.." && pwd)"
# Every other REQUIRED value, held valid, so paigasus.validate's per-value refusals (SMA-513
# Task 14) do not block this script's own render assertions for the wrong reason.
BASE=(--kube-version 1.31.0 --set ingress.host=console.example.test \
  --set ingress.tlsSecretName=console-tls \
  --set oidc.issuer=https://idp.example.test/realms/paigasus \
  --set oidc.clientId=paigasus-console \
  --set oidc.existingSecret=paigasus-console-secret \
  --set postgres.existingSecret=paigasus-postgres-secret \
  --set zones.iam.backend.apiKeysPepperSecret=paigasus-iam-pepper \
  --set zones.gateway.backend.url=http://gw.example.test:8088 "$@")
ec=0

# The "${X[@]+...}" guards below are load-bearing, not noise. MEASURED: bash 3.2.57
# treats "${A[@]}" on an EMPTY array as an unbound variable under `set -u`, so a
# no-argument run would abort before the first row. bash 5.x does not. Some gates in
# this repo run under 3.2.

# Each reader below takes ALL of stdin before it parses. yaml.safe_load_all() on the stream reads
# lazily, so a `break` at the first match could exit before printf wrote the whole render. printf
# then dies of SIGPIPE (141), and pipefail plus `set -e` end the script with no message. MEASURED
# on a host whose pipe holds 512 bytes; a 64 KiB pipe hides it until the render grows past it.

keys() {  # keys() <json>
  printf '%s' "$1" | python3 -c 'import json,sys;print(" ".join(sorted(json.load(sys.stdin))))'
}

check() {
  local label="$1" want="$2"; shift 2
  local out zones services
  if ! out="$(helm template t "$CHART" "${BASE[@]+"${BASE[@]}"}" "$@" 2>&1)"; then
    echo "FAIL [$label]: expected a successful render"; printf '%s\n' "$out"; ec=1; return
  fi
  zones="$(printf '%s' "$out" | python3 -c '
import sys,yaml
for d in yaml.safe_load_all(sys.stdin.read()):
    if d and d.get("kind")=="ConfigMap" and d["metadata"]["name"].endswith("-zonemap"):
        print(d["data"]["PAIGASUS_ZONES"]); break')"
  services="$(printf '%s' "$out" | python3 -c '
import sys,yaml
for d in yaml.safe_load_all(sys.stdin.read()):
    if d and d.get("kind")=="ConfigMap" and d["metadata"]["name"].endswith("-zonemap"):
        print(d["data"]["PAIGASUS_SERVICES"]); break')"
  for pair in "zones:$zones" "services:$services"; do
    local name="${pair%%:*}" json="${pair#*:}" got
    got="$(keys "$json")"
    if [ "$got" != "$want" ]; then
      echo "FAIL [$label/$name]: got \"$got\", want \"$want\""; ec=1
    else
      echo "  ok [$label/$name]: $got"
    fi
  done
}

# SMA-911. The agent host's own projections must agree: the Service selects the Deployment's pods
# and no other pods; the port, the env bind address and the probes name one port; the ConfigMap
# holds configToml byte for byte; the mounts and the env file path agree; the pod spec holds the
# values that the golden file pins. A second render with agentHost null holds no agent-host object.
agent_host_projection() {  # agent_host_projection <label> <args...>
  local label="$1"; shift
  local out verdict
  if ! out="$(helm template t "$CHART" "${BASE[@]+"${BASE[@]}"}" "$@" 2>&1)"; then
    echo "FAIL [$label]: expected a successful render"; printf '%s\n' "$out"; ec=1; return
  fi
  verdict="$(printf '%s' "$out" | python3 -c '
import sys, yaml
toml_path, rules_path = sys.argv[1], sys.argv[2]
docs = [d for d in yaml.safe_load_all(sys.stdin.read()) if d]
problems = []
def of(kind, suffix):
    return [d for d in docs if d.get("kind") == kind and d["metadata"]["name"].endswith(suffix)]
deps, svcs, cms = of("Deployment", "-agent-host"), of("Service", "-agent-host"), of("ConfigMap", "-agent-host-config")
# 1. Exactly one of each.
for kind, found in (("Deployment", deps), ("Service", svcs), ("ConfigMap", cms)):
    if len(found) != 1:
        problems.append(f"{len(found)} agent-host {kind} objects, want 1")
if not problems:
    dep, svc, cm = deps[0], svcs[0], cms[0]
    pod = dep["spec"]["template"]["spec"]
    pod_labels = dep["spec"]["template"]["metadata"]["labels"]
    want = {"app.kubernetes.io/name": "agent-host", "app.kubernetes.io/instance": "t"}
    # 2. The Service selects the agent-host pods, and only them.
    sel = svc["spec"]["selector"]
    if sel != want or pod_labels != want:
        problems.append(f"Service selector {sel} and pod labels {pod_labels}, want both {want}")
    if dep["spec"]["selector"]["matchLabels"] != want:
        problems.append("Deployment matchLabels %s, want %s" % (dep["spec"]["selector"]["matchLabels"], want))
    for other in docs:
        if other.get("kind") == "Deployment" and other is not dep:
            labels = other["spec"]["template"]["metadata"].get("labels") or {}
            if all(labels.get(k) == v for k, v in sel.items()):
                problems.append("Deployment %s pods match the agent-host selector" % other["metadata"]["name"])
    # 3. One port, named http, 8086, and everything names it.
    (c,) = pod["containers"]
    ports = {p["name"]: p["containerPort"] for p in c.get("ports", [])}
    if ports != {"http": 8086}:
        problems.append(f"container ports {ports}, want only http 8086")
    sports = [(p["name"], p.get("targetPort")) for p in svc["spec"]["ports"]]
    if sports != [("http", "http")] or svc["spec"]["ports"][0].get("port") != 8086:
        problems.append("Service ports %s, want http 8086 -> http" % svc["spec"]["ports"])
    env = {e["name"]: e for e in c.get("env", [])}
    if env.get("AGENT_HOST_HTTP_ADDR", {}).get("value") != "0.0.0.0:8086":
        problems.append("AGENT_HOST_HTTP_ADDR is %s, want 0.0.0.0:8086" % env.get("AGENT_HOST_HTTP_ADDR"))
    for probe in ("startupProbe", "livenessProbe", "readinessProbe"):
        port = ((c.get(probe) or {}).get("httpGet") or {}).get("port")
        if port != "http":
            problems.append(f"{probe} port is {port!r}, want http")
    # 4. The ConfigMap holds configToml byte for byte.
    with open(toml_path, encoding="utf-8") as f:
        want_toml = f.read()
    if cm["data"].get("agent-host.toml") != want_toml:
        problems.append("ConfigMap data[agent-host.toml] differs from the agent-host.toml fixture")
    # 5. workingDir is the ConfigMap mount; no secret mount sits inside it; the env key file is
    # the gateway secret mount plus /api-key.
    vols = {v["name"]: v for v in pod.get("volumes", [])}
    mounts = {m["name"]: m["mountPath"] for m in c.get("volumeMounts", [])}
    config_vol = [n for n, v in vols.items() if (v.get("configMap") or {}).get("name") == cm["metadata"]["name"]]
    if len(config_vol) != 1 or c.get("workingDir") != mounts.get(config_vol[0]):
        problems.append("workingDir %r is not the ConfigMap mount path %s" % (c.get("workingDir"), [mounts.get(n) for n in config_vol]))
    wd = (c.get("workingDir") or "").rstrip("/")
    for n, v in vols.items():
        if "secret" in v and (mounts.get(n) == wd or (mounts.get(n) or "").startswith(wd + "/")):
            problems.append(f"secret mount {n} at {mounts.get(n)} is inside the workingDir {wd}")
    gw = mounts.get("secret-gateway")
    key_file = env.get("AGENT_HOST_GATEWAY__API_KEY_FILE", {}).get("value")
    if gw is None or key_file != gw + "/api-key":
        problems.append(f"AGENT_HOST_GATEWAY__API_KEY_FILE is {key_file!r}, want the secret-gateway mount {gw!r} plus /api-key")
    # 6. The pod spec values.
    if dep["spec"].get("strategy", {}).get("type") != "Recreate":
        problems.append("strategy %s, want type Recreate" % dep["spec"].get("strategy"))
    grace = pod.get("terminationGracePeriodSeconds")
    if type(grace) is not int or grace != 60:
        problems.append(f"terminationGracePeriodSeconds is {grace!r}, want the int 60")
    sc = pod.get("securityContext") or {}
    for k, v in (("runAsUser", 65532), ("runAsGroup", 65532), ("runAsNonRoot", True)):
        if sc.get(k) != v or type(sc.get(k)) is not type(v):
            problems.append(f"pod securityContext {k} is {sc.get(k)!r}, want {v!r}")
    # 8. The ServiceMonitor selects exactly one Service, the agent-host one, and scrapes port http.
    sms = [d for d in docs if d.get("kind") == "ServiceMonitor"]
    if len(sms) != 1:
        problems.append(f"{len(sms)} ServiceMonitor objects, want 1")
    else:
        sm = sms[0]
        msel = sm["spec"]["selector"]["matchLabels"]
        hit = [d for d in docs if d.get("kind") == "Service"
               and all((d["metadata"].get("labels") or {}).get(k) == v for k, v in msel.items())]
        if len(hit) != 1 or not hit[0]["metadata"]["name"].endswith("-agent-host"):
            problems.append("ServiceMonitor selector %s matches %d Services %s, want exactly the agent-host Service" % (msel, len(hit), [h["metadata"]["name"] for h in hit]))
        if sm["spec"]["endpoints"] != [{"port": "http", "path": "/metrics", "interval": "30s"}]:
            problems.append("ServiceMonitor endpoints %s" % sm["spec"]["endpoints"])
        if sm["metadata"].get("labels", {}).get("release") != "prom":
            problems.append("ServiceMonitor label release is not prom")
    # 9. The PrometheusRule holds the alerts of the ops file (thirteen since SMA-1064), and its annotations keep the
    # Prometheus templates as text (spec A3: no tpl on the rules file).
    prs = [d for d in docs if d.get("kind") == "PrometheusRule"]
    if len(prs) != 1:
        problems.append(f"{len(prs)} PrometheusRule objects, want 1")
    else:
        pr = prs[0]
        groups = pr["spec"].get("groups") or []
        if not groups or groups[0].get("name") != "agent-host" or len(groups[0].get("rules", [])) != 13:
            problems.append("PrometheusRule group is not agent-host with thirteen rules")
        else:
            with open(rules_path, encoding="utf-8") as f:
                want_names = [r["alert"] for r in yaml.safe_load(f)["groups"][0]["rules"]]
            got_names = [r["alert"] for r in groups[0]["rules"]]
            if got_names != want_names:
                problems.append(f"PrometheusRule alerts {got_names}, want {want_names}")
            if not any("{{ $labels.instance }}" in r["annotations"]["summary"] for r in groups[0]["rules"]):
                problems.append("no summary keeps the literal {{ $labels.instance }}")
        if pr["metadata"].get("labels", {}).get("release") != "prom":
            problems.append("PrometheusRule label release is not prom")
print("|".join(problems) if problems else "OK")' "$HERE/agent-host/agent-host.toml" "$HERE/../files/agent-host.rules.yml" 2>&1)" || true
  if [ "$verdict" = "OK" ]; then
    echo "  ok [$label]"
  else
    echo "FAIL [$label]: $verdict"; ec=1
  fi
  # 7. The null render (K2): no --set-file and no configToml, so R1 to R8 must not run.
  if ! out="$(helm template t "$CHART" "${BASE[@]+"${BASE[@]}"}" -f "$HERE/agent-host/values.yaml" --set agentHost=null 2>&1)"; then
    echo "FAIL [$label/null]: expected a successful render"; printf '%s\n' "$out"; ec=1; return
  fi
  verdict="$(printf '%s' "$out" | python3 -c '
import sys, yaml
names = [d["kind"] + "/" + d["metadata"]["name"] for d in yaml.safe_load_all(sys.stdin.read()) if d]
bad = [n for n in names if "agent-host" in n.split("/", 1)[1]]
print("OK" if not bad else "agent-host objects with agentHost null: " + " ".join(bad))' 2>&1)" || true
  if [ "$verdict" = "OK" ]; then
    echo "  ok [$label/null]"
  else
    echo "FAIL [$label/null]: $verdict"; ec=1
  fi
}

# SMA-911. A configToml whose first line is indented must render, and the ConfigMap value must
# equal the input byte for byte. The block scalar needs its indentation indicator for this: without
# it, YAML takes the first line's indent as the block indent. apiKeySecret is cleared, so R6 does
# not ask for [gateway] and [[models]] in this short text.
agent_host_config_verbatim() {  # agent_host_config_verbatim <label>
  local label="$1" toml out verdict
  toml='  log_level = "info"
[worker]
enabled = false
'
  if ! out="$(helm template t "$CHART" "${BASE[@]+"${BASE[@]}"}" -f "$HERE/agent-host/values.yaml" \
      --set agentHost.gateway.apiKeySecret= \
      --set-json "agentHost.configToml=$(printf '%s' "$toml" | python3 -c 'import json,sys;print(json.dumps(sys.stdin.read()))')" 2>&1)"; then
    echo "FAIL [$label]: expected a successful render"; printf '%s\n' "$out"; ec=1; return
  fi
  verdict="$(printf '%s' "$out" | python3 -c '
import sys, yaml
want = sys.argv[1]
cms = [d for d in yaml.safe_load_all(sys.stdin.read())
       if d and d.get("kind") == "ConfigMap" and d["metadata"]["name"].endswith("-agent-host-config")]
got = cms[0]["data"].get("agent-host.toml") if len(cms) == 1 else None
print("OK" if got == want else "ConfigMap data[agent-host.toml] is %r, want %r" % (got, want))' "$toml" 2>&1)" || true
  if [ "$verdict" = "OK" ]; then
    echo "  ok [$label]"
  else
    echo "FAIL [$label]: $verdict"; ec=1
  fi
}

# SMA-911. With both Prometheus switches on and agentHost off, the render holds no ServiceMonitor
# and no PrometheusRule.
agent_host_off_no_prometheus() {  # agent_host_off_no_prometheus <label>
  local label="$1" out verdict
  if ! out="$(helm template t "$CHART" "${BASE[@]+"${BASE[@]}"}" \
      --set agentHost.metrics.serviceMonitor.enabled=true \
      --set agentHost.metrics.prometheusRule.enabled=true 2>&1)"; then
    echo "FAIL [$label]: expected a successful render"; printf '%s\n' "$out"; ec=1; return
  fi
  verdict="$(printf '%s' "$out" | python3 -c '
import sys, yaml
bad = [d["kind"] for d in yaml.safe_load_all(sys.stdin.read()) if d and d.get("kind") in ("ServiceMonitor", "PrometheusRule")]
print("OK" if not bad else "objects with agentHost off: " + " ".join(bad))' 2>&1)" || true
  if [ "$verdict" = "OK" ]; then
    echo "  ok [$label]"
  else
    echo "FAIL [$label]: $verdict"; ec=1
  fi
}

# SMA-911. Every Secret volume of the agent-host Deployment has defaultMode 288 (0440), and the pod
# has fsGroup 65532. The files are root-owned: the group grant lets uid 65532 read them. The render
# holds two Secret volumes: secret-gateway and one secretFiles entry.
agent_host_secret_modes() {  # agent_host_secret_modes <label> <args...>
  local label="$1"; shift
  local out verdict
  if ! out="$(helm template t "$CHART" "${BASE[@]+"${BASE[@]}"}" "$@" 2>&1)"; then
    echo "FAIL [$label]: expected a successful render"; printf '%s\n' "$out"; ec=1; return
  fi
  verdict="$(printf '%s' "$out" | python3 -c '
import sys, yaml
docs = [d for d in yaml.safe_load_all(sys.stdin.read()) if d]
deps = [d for d in docs if d.get("kind") == "Deployment" and d["metadata"]["name"].endswith("-agent-host")]
if len(deps) != 1:
    print("want one agent-host Deployment, got %d" % len(deps)); sys.exit(0)
spec = deps[0]["spec"]["template"]["spec"]
problems = []
if spec.get("securityContext", {}).get("fsGroup") != 65532:
    problems.append("fsGroup is %r, want 65532" % spec.get("securityContext", {}).get("fsGroup"))
vols = [v for v in spec["volumes"] if "secret" in v]
if len(vols) != 2:
    problems.append("want 2 Secret volumes, got %d" % len(vols))
for v in vols:
    if v["secret"].get("defaultMode") != 288:
        problems.append("volume %s defaultMode is %r, want 288" % (v["name"], v["secret"].get("defaultMode")))
print("OK" if not problems else "; ".join(problems))' 2>&1)" || true
  if [ "$verdict" = "OK" ]; then
    echo "  ok [$label]"
  else
    echo "FAIL [$label]: $verdict"; ec=1
  fi
}

# SMA-795. The gRPC port has three projections that must agree: the Deployment container port, the
# Service port, and PAIGASUS_AGENTS_GRPC_URL in the console env. The host of the URL comes from the
# rendered agent-host Service name, not from a literal. Modes: "on" wants port 9096 in all three;
# "off" wants no port named grpc and no PAIGASUS_AGENTS_GRPC_URL key; "none" wants no agent-host
# object and no key.
agent_host_grpc_projection() {  # agent_host_grpc_projection <label> <on|off|none> <args...>
  local label="$1" mode="$2"; shift 2
  local out verdict
  if ! out="$(helm template t "$CHART" "${BASE[@]+"${BASE[@]}"}" "$@" 2>&1)"; then
    echo "FAIL [$label]: expected a successful render"; printf '%s\n' "$out"; ec=1; return
  fi
  verdict="$(printf '%s' "$out" | python3 -c '
import sys, yaml
mode = sys.argv[1]
docs = [d for d in yaml.safe_load_all(sys.stdin.read()) if d]
problems = []
def of(kind, suffix):
    return [d for d in docs if d.get("kind") == kind and d["metadata"]["name"].endswith(suffix)]
deps, svcs = of("Deployment", "-agent-host"), of("Service", "-agent-host")
envs = of("ConfigMap", "-console-env")
if len(envs) != 1:
    problems.append("%d console-env ConfigMaps, want 1" % len(envs))
url = envs[0]["data"].get("PAIGASUS_AGENTS_GRPC_URL") if len(envs) == 1 else None
if mode == "none":
    if deps or svcs:
        problems.append("agent-host objects with agentHost off")
    if url is not None:
        problems.append("PAIGASUS_AGENTS_GRPC_URL is %r with agentHost off" % url)
else:
    if len(deps) != 1 or len(svcs) != 1:
        problems.append("want one agent-host Deployment and Service, got %d and %d" % (len(deps), len(svcs)))
    else:
        cports = [p for c in deps[0]["spec"]["template"]["spec"]["containers"] for p in c.get("ports", [])]
        sports = svcs[0]["spec"]["ports"]
        cg = [p for p in cports if p.get("name") == "grpc"]
        sg = [p for p in sports if p.get("name") == "grpc"]
        if mode == "on":
            if [p.get("containerPort") for p in cg] != [9096]:
                problems.append("container ports named grpc: %r, want one 9096" % cg)
            if len(sg) != 1 or sg[0].get("port") != 9096 or sg[0].get("targetPort") != "grpc":
                problems.append("Service ports named grpc: %r, want port 9096 and targetPort grpc" % sg)
            want = "http://%s:9096" % svcs[0]["metadata"]["name"]
            if url != want:
                problems.append("PAIGASUS_AGENTS_GRPC_URL is %r, want %r" % (url, want))
        else:
            if cg or sg:
                problems.append("a port named grpc is rendered with no grpcPort")
            if url is not None:
                problems.append("PAIGASUS_AGENTS_GRPC_URL is %r with no grpcPort" % url)
print("OK" if not problems else "; ".join(problems))' "$mode" 2>&1)" || true
  if [ "$verdict" = "OK" ]; then
    echo "  ok [$label]"
  else
    echo "FAIL [$label]: $verdict"; ec=1
  fi
}

# SMA-799. The agents zone has no backend. PAIGASUS_SERVICES.agents is the HTTP address of the
# agent-host Service: its name and port come from the rendered Service, not from a literal.
# PAIGASUS_ZONES.agents is its base path. PAIGASUS_AGENTS_GRPC_URL is set, and the Deployment of
# the agents console exists, with PAIGASUS_ZONE agents. The render holds no agents backend object.
agents_zone_projection() {  # agents_zone_projection <label> <args...>
  local label="$1"; shift
  local out verdict
  if ! out="$(helm template t "$CHART" "${BASE[@]+"${BASE[@]}"}" "$@" 2>&1)"; then
    echo "FAIL [$label]: expected a successful render"; printf '%s\n' "$out"; ec=1; return
  fi
  verdict="$(printf '%s' "$out" | python3 -c '
import sys, yaml, json
docs = [d for d in yaml.safe_load_all(sys.stdin.read()) if d]
problems = []
def of(kind, suffix):
    return [d for d in docs if d.get("kind") == kind and d["metadata"]["name"].endswith(suffix)]
zm = of("ConfigMap", "-zonemap")
env = of("ConfigMap", "-console-env")
svcs = of("Service", "-agent-host")
if len(zm) != 1 or len(env) != 1 or len(svcs) != 1:
    print("want one zonemap, one console-env and one agent-host Service; got %d, %d, %d" % (len(zm), len(env), len(svcs))); sys.exit(0)
zones = json.loads(zm[0]["data"]["PAIGASUS_ZONES"])
services = json.loads(zm[0]["data"]["PAIGASUS_SERVICES"])
http = [p for p in svcs[0]["spec"]["ports"] if p.get("name") == "http"]
if len(http) != 1:
    problems.append("agent-host Service has %d ports named http" % len(http))
else:
    want = "http://%s:%d" % (svcs[0]["metadata"]["name"], http[0]["port"])
    if services.get("agents") != want:
        problems.append("PAIGASUS_SERVICES.agents is %r, want %r" % (services.get("agents"), want))
if zones.get("agents") != "/agents":
    problems.append("PAIGASUS_ZONES.agents is %r, want /agents" % zones.get("agents"))
want_grpc = "http://%s:9096" % svcs[0]["metadata"]["name"]
if env[0]["data"].get("PAIGASUS_AGENTS_GRPC_URL") != want_grpc:
    problems.append("PAIGASUS_AGENTS_GRPC_URL is %r, want %r" % (env[0]["data"].get("PAIGASUS_AGENTS_GRPC_URL"), want_grpc))
deps = of("Deployment", "-agents-console")
if len(deps) != 1:
    problems.append("%d agents console Deployments, want 1" % len(deps))
else:
    zone_env = [e.get("value") for c in deps[0]["spec"]["template"]["spec"]["containers"] for e in c.get("env", []) if e.get("name") == "PAIGASUS_ZONE"]
    if zone_env != ["agents"]:
        problems.append("agents console PAIGASUS_ZONE is %r" % zone_env)
    image = deps[0]["spec"]["template"]["spec"]["containers"][0]["image"]
    if not image.startswith("ghcr.io/smk1085/paigasus-agents-console:"):
        problems.append("agents console image is %r" % image)
bad = [d["kind"] + "/" + d["metadata"]["name"] for d in docs if d.get("kind") in ("Deployment", "Service") and d["metadata"]["name"].endswith("-agents-backend")]
if bad:
    problems.append("agents backend objects: " + " ".join(bad))
print("OK" if not problems else "; ".join(problems))' 2>&1)" || true
  if [ "$verdict" = "OK" ]; then
    echo "  ok [$label]"
  else
    echo "FAIL [$label]: $verdict"; ec=1
  fi
}

check "iam only"        "iam"         --set zones.gateway.enabled=false
check "iam and gateway" "gateway iam" --set zones.gateway.enabled=true
agent_host_projection "agent host" -f "$HERE/agent-host/values.yaml" \
  --set-file "agentHost.configToml=$HERE/agent-host/agent-host.toml"
agent_host_config_verbatim "agent host config indented first line"
agent_host_secret_modes "agent host secret volumes 0440 and fsGroup" -f "$HERE/agent-host/values.yaml" \
  --set-file "agentHost.configToml=$HERE/agent-host/agent-host.toml"
agent_host_off_no_prometheus "agent host off, Prometheus switches on"
agent_host_grpc_projection "agent host grpc port" on -f "$HERE/agent-host/values.yaml" \
  --set agentHost.grpcPort=9096 --set-file "agentHost.configToml=$HERE/agent-host/agent-host-grpc.toml"
agent_host_grpc_projection "agent host without grpc port" off -f "$HERE/agent-host/values.yaml" \
  --set-file "agentHost.configToml=$HERE/agent-host/agent-host.toml"
agent_host_grpc_projection "grpc port with agent host off" none \
  --set agentHost.enabled=false --set agentHost.grpcPort=9096

agents_zone_projection "agents zone" -f "$HERE/agent-host/values.yaml" --set zones.agents.enabled=true \
  --set agentHost.grpcPort=9096 --set-file "agentHost.configToml=$HERE/agent-host/agent-host-grpc.toml"
check "iam, gateway and agents" "agents gateway iam" --set zones.gateway.enabled=true --set zones.agents.enabled=true \
  -f "$HERE/agent-host/values.yaml" --set agentHost.grpcPort=9096 \
  --set-file "agentHost.configToml=$HERE/agent-host/agent-host-grpc.toml"
# A release made before the zone existed has no zones.agents key under --reuse-values.
check "agents key absent" "iam" --set zones.gateway.enabled=false --set zones.agents=null

if [ "$ec" -eq 0 ]; then echo "== chart maps OK =="; fi
exit "$ec"
