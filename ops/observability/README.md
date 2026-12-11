# Observability stack (local)

Local Prometheus + Grafana stack for scraping `/metrics` off the IAM,
Gateway and agent host services during development. Not for production use.

## Quickstart

1. Start the services (each exposes `/metrics` on its HTTP listener):

   ```bash
   cargo run -p paigasus-iam       # http://0.0.0.0:8080/metrics
   cargo run -p paigasus-gateway   # http://0.0.0.0:8088/metrics
   ```

   The agent host serves `/metrics` on `0.0.0.0:8086` (its `http_addr`). To serve it on
   another listener, set `AGENT_HOST_METRICS__ADDR`. Then change the `agent-host` target
   in `prometheus/prometheus.yml` to the same port. See
   [`docs/ops/RUNBOOK-agent-host.md`](../../docs/ops/RUNBOOK-agent-host.md).

2. Start the stack:

   ```bash
   cd ops/observability
   docker compose up
   ```

3. Prometheus: <http://localhost:9090> (scrapes the services via
   `host.docker.internal`). Grafana: <http://localhost:3000> (anonymous
   admin login, provisioned dashboards under **Dashboards**).

4. Stop with `docker compose down` (add `-v` to also drop Prometheus's TSDB
   volume).

## Layout

- `docker-compose.yml` — Prometheus, Grafana and Tempo services. Tempo takes OTLP traces on port 4318 and serves its API on port 3200. The agent host exporter `endpoint` is `http://localhost:4318/v1/traces`. Tempo has no volume, so the traces are lost when you remove the container (development only).
- `tempo/tempo.yaml` — single-binary Tempo config: OTLP HTTP receiver and local storage.
- `prometheus/prometheus.yml` — scrape config for the `iam`, `gateway` and
  `agent-host` jobs, plus alert-rule loading.
- `prometheus/rules/` — alerting/recording rules (`*.rules.yml`), with
  `promtool`-driven unit tests under `prometheus/rules/tests/`. **One file per
  service** (`iam`, `gateway`); an alert that applies across services gets its own
  scope-named file (`targets.rules.yml` for scrape-target health) rather than
  living in one service's file or in a `common`/`misc` catch-all. Every file is
  picked up by a glob — `prometheus.yml`, the `repo:promtool` gate and the
  compose bind-mount all glob this directory — so adding one needs no config change.
- `grafana/provisioning/` — Grafana datasource + dashboard-provider config.
- `grafana/dashboards/` — provisioned dashboard JSON for each service.

## Runbook

For alert response and troubleshooting, see
[`docs/ops/RUNBOOK-observability.md`](../../docs/ops/RUNBOOK-observability.md).
