#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# SMA-500 — build and smoke-test the service container images.
#
# Deliberately NOT a Moon task: a `repo:*` task would have to join ci.yml's `T=(…)` array (a
# --release build on every affected PR, against a 30-minute timeout and the ~14 GB disk that
# cedar-policy has already overflowed once) or become a T_EXEMPT entry. It runs from
# .github/workflows/images.yml instead.
#
# usage: ci/images/run.sh build [iam|gateway|agent-host|egress-proxy]     # scopes the build
#        ci/images/run.sh smoke [iam|gateway|agent-host|egress-proxy]...   # no argument: iam and gateway only; else exactly those
#        ci/images/run.sh smoke <iam-console|gateway-console|agents-console>...   # SMA-688: paigasus-<key>:dev
#        ci/images/run.sh all                       # build iam and gateway + smoke; takes no service arg
#        ci/images/run.sh build-oci <key> <outdir>  # SMA-658/SMA-688: OCI archive, no --load
#        ci/images/run.sh load-oci <archive> <image-name>     # load + identity check (prints M3)
#        ci/images/run.sh rehearse <archive.oci.tar>...      # SMA-658: publish steps vs two local registries
#        ci/images/run.sh smoke agent-host-sandbox        # SMA-925: two agent-host rows with the Bash tool sandbox (needs both images)
#        ci/images/run.sh build-sandbox-rootfs [--target test]   # SMA-925: paigasus-agent-sandbox:dev, or :test with the hostile helper
#        ci/images/run.sh export-sandbox-rootfs <tag> <dir>      # SMA-925: write the root file system of an image into <dir>, check it
#        ci/images/run.sh smoke-sandbox-rootfs                   # SMA-925: curl and git run in the image; the export checks pass
#        ci/images/run.sh chisel-self-test              # SMA-875: build the chisel-dpkg-status-test stage, with the rootfs retry
#        ci/images/run.sh build-console [iam|gateway|agents]   # SMA-513: console image; [iam|gateway|agents] scopes the build
#        ci/images/run.sh all-consoles                    # SMA-513: build the three consoles + smoke; takes no service arg
#        ci/images/run.sh context-check                   # SMA-671: fail on a host artifact in a Docker build context
# <key> is a chain key of ci/images/chains.toml: iam, gateway, agent-host, iam-console, gateway-console or
# agents-console.
# Two switches of the console smoke (`smoke <console-key>` and `all-consoles`):
#   PAIGASUS_SMOKE_KERNEL_CONTROL  unset or `on` runs the kernel control row; `off` skips it
#                                  (release.yml). Any other value is a usage error.
#   CONSOLE_PARITY_REQUIRED        `1` makes a missing host build an error (images.yml, SMA-671);
#                                  unset, empty or `0` prints "NOT CHECKED" (release.yml, a local
#                                  run). Any other value is a usage error.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
REGISTRY="${PAIGASUS_IMAGE_REGISTRY:-ghcr.io/smk1085}"
REVISION="$(git -C "$ROOT" rev-parse HEAD)"

# SMA-875. build_rs_with_retry makes at most RS_BUILD_ATTEMPTS attempts of an rs image build. The
# pauses are the waits before attempt 2 and before attempt 3, in seconds. No environment variable
# changes them: ci/images/build-retry-selftest.sh pins these two lines as they are.
RS_BUILD_ATTEMPTS=3
RS_BUILD_PAUSES=(30 60)

# proto prints an NDJSON preamble on STDOUT inside an agent session, and that poisons every
# `$(...)` capture of a shimmed tool such as the Python package manager (CLAUDE.md, SMA-609). Exported once here so every
# capture below inherits it.
export PROTO_REPORTER=text

# The release decisions live in release_decision.py so a self-test can prove them (SMA-658).
# Standard library only: no project, no lock, any Python >= 3.12 that the wrapper's `script` operation can find.
decide() {
  bash "$ROOT/ci/python-env/run.sh" script "$HERE/release_decision.py" "$@"
}

# kv "<key=value lines>" <key> — the value of one key, or an empty string.
kv() {
  printf '%s\n' "$1" | sed -n "s/^$2=//p"
}

# Digest-pinned smoke-test dependencies. This branch's whole design argument is that a floating
# tag is the least-pinned input in a repo that pins everything else, so the smoke path pins its
# own images too rather than trusting `postgres:16-alpine` (which genuinely floats) or
# `curlimages/curl:8.11.1` (tag-immutable in practice, but pin it anyway for consistency). Both
# are the multi-platform manifest-list digest, so the pin resolves on amd64 and arm64 alike.
# Refresh with:
#   docker buildx imagetools inspect postgres:16-alpine --format '{{.Manifest.Digest}}'
#   docker buildx imagetools inspect curlimages/curl:8.11.1 --format '{{.Manifest.Digest}}'
POSTGRES_16_ALPINE_DIGEST="postgres:16-alpine@sha256:cf78e76683b9ca8c5733cbbdce6c9262b45b6767934dd0a95e671f9a0fc20685"
CURL_8_11_1_DIGEST="curlimages/curl:8.11.1@sha256:c1fe1679c34d9784c1b0d1e5f62ac0a79fca01fb6377cdd33e90473c6f9f9a69"

# SMA-658: the two throwaway registries that `rehearse` pushes to. Refresh with:
#   docker buildx imagetools inspect registry:2 --format '{{.Manifest.Digest}}'
REGISTRY_2_DIGEST="registry:2@sha256:a3d8aaa63ed8681a604f1dea0aa03f100d5895b6a58ace528858a7b332415373"

crate_for() {
  case "$1" in
    iam)     echo "paigasus-iam" ;;
    gateway) echo "paigasus-gateway" ;;
    agent-host) echo "paigasus-agent-host" ;;
    # SMA-921: the egress-proxy sidecar. It is NOT a release key: it has no row in chains.toml, so
    # kind_for_key does not know it and build-oci refuses it. Only `build` and `smoke` take it.
    egress-proxy) echo "paigasus-egress-proxy" ;;
    *) echo "unknown service: $1" >&2; return 1 ;;
  esac
}

# SMA-688: every release key, mapped ONCE. A key is a chain key of ci/images/chains.toml. This
# file keeps its own bash table on purpose (spec § 4.1). A key that the registry names and this
# table does not know fails kind_for_key, and so fails build-oci and smoke for that key.
kind_for_key() {
  case "$1" in
    iam|gateway|agent-host) echo cargo ;;
    iam-console|gateway-console|agents-console) echo npm ;;
    *) echo "unknown release key: $1" >&2; return 1 ;;
  esac
}

# SMA-921 (F18): the kind of a `smoke` argument. The sidecar `egress-proxy` has no release chain, so
# kind_for_key does not know it (and build-oci refuses it). Only the `smoke` dispatch calls this.
smoke_kind_for_key() {
  case "$1" in
    egress-proxy | agent-host-sandbox) echo cargo ;;
    *) kind_for_key "$1" ;;
  esac
}

# The console zone of a console key: `iam-console` -> `iam`. The console helpers below
# (app_for, base_path_for, console_probe_path_for) take the zone, never the key.
zone_for_key() {
  case "$1" in
    iam-console) echo iam ;;
    gateway-console) echo gateway ;;
    agents-console) echo agents ;;
    *) echo "not a console key: $1" >&2; return 1 ;;
  esac
}

# The pins in rs/Dockerfile are only as good as their agreement with the repo's own toolchain
# pin. `FROM rust:X.Y.Z` does NOT decide which compiler runs — rust-toolchain.toml is inside the
# build context and rustup honours it — so a channel bump would leave the Dockerfile looking
# pinned and being nothing of the sort (SMA-500 D3). Three sites must all agree: the toolchain's
# own `channel`, the Dockerfile's `FROM rust:X.Y.Z` tag, and its `ENV RUSTUP_TOOLCHAIN=X.Y.Z` —
# the FROM tag alone is decorative without the ENV line actually pinning what rustup resolves.
assert_pins() {
  local dockerfile="$ROOT/rs/Dockerfile"
  local channel from_version rustup_toolchain
  channel="$(grep -E '^channel[[:space:]]*=' "$ROOT/rs/rust-toolchain.toml" | sed -n 1p | sed -E 's/.*"([^"]+)".*/\1/')"
  from_version="$(grep -oE '^FROM rust:[0-9]+\.[0-9]+\.[0-9]+' "$dockerfile" | sed -n 1p | sed 's/^FROM rust://')"
  if [ "$channel" != "$from_version" ]; then
    echo "::error::rs/Dockerfile's FROM tag (rust:${from_version}) disagrees with rs/rust-toolchain.toml's channel (${channel})." >&2
    echo "  Bump the FROM line (and its digest) together with the toolchain, or the image ships a different compiler." >&2
    return 1
  fi
  # The FROM tag alone does not pin the compiler rustup actually runs — rust-toolchain.toml is
  # inside the build context and rustup honours it over the image. ENV RUSTUP_TOOLCHAIN is what
  # closes that gap, so it must agree with channel/FROM too, or a bump that forgets this one line
  # reintroduces the exact drift the FROM/channel check above exists to prevent.
  rustup_toolchain="$(grep -oE '^ENV RUSTUP_TOOLCHAIN=[0-9]+\.[0-9]+\.[0-9]+' "$dockerfile" | sed -n 1p | sed 's/^ENV RUSTUP_TOOLCHAIN=//')"
  if [ "$channel" != "$rustup_toolchain" ]; then
    echo "::error::rs/Dockerfile's ENV RUSTUP_TOOLCHAIN (${rustup_toolchain:-<missing>}) disagrees with rs/rust-toolchain.toml's channel (${channel})." >&2
    echo "  Bump ENV RUSTUP_TOOLCHAIN together with the FROM line and the toolchain, or the builder can resolve a different compiler than the FROM tag implies." >&2
    return 1
  fi
  # Builder glibc must be <= runtime glibc. bookworm is 2.36, noble (ubuntu:24.04) is 2.39.
  # Inverting it fails at CONTAINER START with `GLIBC_2.4x not found`, not at build time.
  if ! grep -qE '^FROM rust:[0-9.]+-bookworm@sha256:' "$dockerfile"; then
    echo "::error::the builder base must stay a digest-pinned -bookworm tag (glibc 2.36 <= the runtime's 2.39)." >&2
    return 1
  fi
  # The rootfs stage's FROM tag and its `chisel cut --release ubuntu-X.Y` must name the SAME
  # release: chisel cuts package slices out of a specific Ubuntu release manifest, so an
  # ubuntu:25.04 bump that forgot to also bump `--release ubuntu-24.04` would cut 24.04 slices
  # into a 25.04-labelled rootfs — nothing else here or in the smoke suite would notice.
  local ubuntu_from ubuntu_chisel
  ubuntu_from="$(grep -oE '^FROM ubuntu:[0-9]+\.[0-9]+' "$dockerfile" | sed -n 1p | sed 's/^FROM ubuntu://')"
  ubuntu_chisel="$(grep -oE 'chisel cut --release ubuntu-[0-9]+\.[0-9]+' "$dockerfile" | sed -n 1p | sed 's/.*ubuntu-//')"
  if [ "$ubuntu_from" != "$ubuntu_chisel" ]; then
    echo "::error::rs/Dockerfile's FROM tag (ubuntu:${ubuntu_from}) disagrees with its chisel cut --release (ubuntu-${ubuntu_chisel})." >&2
    echo "  Bump both together, or chisel cuts the wrong release's package slices into the rootfs." >&2
    return 1
  fi
  # AC-2: nothing deployment-varying may be baked. Config reaches the container through
  # IAM_*/GATEWAY_* env at RUNTIME only. Join `\`-continued lines first: an ENV instruction can
  # spread its assignments across multiple physical lines, and IAM_/GATEWAY_ can appear as the
  # 2nd+ token on either the first or a continuation line, not only as the token right after
  # `ENV` — a naive single-line "starts with ENV IAM_/GATEWAY_" match misses both. The
  # instruction match (`[Ee][Nn][Vv]`) is case-insensitive because Docker parses instructions
  # case-insensitively (`env IAM_DATABASE_URL=...` is a valid, equivalent ENV instruction); the
  # variable-name alternation stays case-SENSITIVE on purpose — only IAM_/GATEWAY_ are the
  # repo's actual env prefixes, and lower-casing that half would just as easily hide unrelated
  # matches.
  local joined_env
  joined_env="$(awk '/\\[[:space:]]*$/ { sub(/\\[[:space:]]*$/, " "); printf "%s", $0; next } { print }' "$dockerfile")"
  if grep -nE '^[[:space:]]*[Ee][Nn][Vv][[:space:]]+.*(IAM_|GATEWAY_)' <<<"$joined_env"; then
    echo "::error::rs/Dockerfile bakes service config into the image; configure at runtime via env instead." >&2
    return 1
  fi
  # AC-2 continued, the bigger hole: the ENV guard above only sees baked *env* config. A
  # `COPY iam.toml /iam.toml` into the final stage would bake config just the same, pass the ENV
  # guard, AND pass the smoke suite — a baked TOML layers *beneath* runtime env (figment's
  # documented merge order), so nothing observable changes. The final (last, unnamed
  # `FROM scratch`) stage may therefore COPY exactly two things: the chiseled rootfs and the
  # compiled service binary. Anything else fails closed here rather than shipping silently.
  # SMA-774 adds ONE more exact line: `/out/extra/` holds the compiled policy compiler binary
  # for the IAM image and is empty for the gateway image. The builder stage writes only that
  # binary into it, and it is a program, not deployment config.
  local final_from_line final_stage copy_lines bad_copy
  final_from_line="$(grep -niE '^FROM[[:space:]]' "$dockerfile" | tail -1 | cut -d: -f1)"
  final_stage="$(sed -n "${final_from_line},\$p" "$dockerfile")"
  copy_lines="$(grep -iE '^[[:space:]]*COPY[[:space:]]+' <<<"$final_stage")"
  bad_copy="$(grep -vxE 'COPY --from=rootfs /rootfs /|COPY --from=builder /out/service /usr/local/bin/paigasus-service|COPY --from=builder /out/extra/ /usr/local/bin/' <<<"$copy_lines" || true)"
  if [ -n "$bad_copy" ]; then
    echo "::error::rs/Dockerfile's final stage COPYs something beyond the rootfs and the service binary — this can bake deployment config beneath runtime env, invisible to both the ENV check above and the smoke suite:" >&2
    echo "$bad_copy" >&2
    return 1
  fi
  local start_period
  start_period="$(grep -oE '\-\-start-period=[0-9]+s' "$dockerfile" | sed -n 1p | grep -oE '[0-9]+' || true)"
  if [ -z "$start_period" ]; then
    echo "::error::could not read the HEALTHCHECK --start-period; the grep anchor moved, or the HEALTHCHECK was removed." >&2
    return 1
  fi
  # SMA-571 removed the start-period <-> lock_wait_secs coupling: IAM binds before migrating, so
  # this only has to cover config load + Database::connect + the binds. A floor is kept so that
  # deleting the HEALTHCHECK, or setting --start-period=0s, is still caught — after the coupling
  # was removed, nothing else reads this value at all.
  if [ "$start_period" -lt 30 ]; then
    echo "::error::rs/Dockerfile's HEALTHCHECK --start-period=${start_period}s is below the 30s floor." >&2
    return 1
  fi
  echo "  pins OK: rustc ${channel}, bookworm builder, ubuntu ${ubuntu_from} == chisel release, no baked service config, start-period ${start_period}s >= 30s"
}

# The console image's Node major is a SECOND pin beside .prototools. distroless publishes no
# patch-level tags, so only the major can be held equal — that is the ceiling of this check, not
# an oversight. A distroless bump that crosses a major reds here rather than shipping a runtime
# the repo does not pin.
assert_console_pins() {
  local df="$ROOT/ts/Dockerfile" want_major base_major proto_node proto_pnpm builder_node builder_pnpm
  proto_node="$(sed -n 's/^node = "\([0-9.]*\)"$/\1/p' "$ROOT/.prototools")"
  proto_pnpm="$(sed -n 's/^pnpm = "\([0-9.]*\)"$/\1/p' "$ROOT/.prototools")"
  want_major="${proto_node%%.*}"
  base_major="$(sed -n 's#^FROM gcr\.io/distroless/nodejs\([0-9]*\)-debian13.*#\1#p' "$df")"
  if [ -z "$base_major" ]; then
    echo "::error::ts/Dockerfile: no gcr.io/distroless/nodejsNN-debian13 FROM line found." >&2
    return 1
  fi
  if [ "$base_major" != "$want_major" ]; then
    echo "::error::ts/Dockerfile pins Node ${base_major} but .prototools pins ${proto_node}." >&2
    return 1
  fi
  # The runtime stage's FROM line above only pins Node's MAJOR (distroless publishes no
  # patch-level tags). The builder stage is a full node:X.Y.Z-bookworm tag and CAN be held to the
  # exact .prototools version, so it is — a builder bump that drifts from .prototools would
  # otherwise compile the console with a Node the repo does not pin, unnoticed by the check above.
  builder_node="$(sed -n 's/^FROM node:\([0-9.]*\)-bookworm.*/\1/p' "$df" | sed -n 1p)"
  if [ -z "$builder_node" ]; then
    echo "::error::ts/Dockerfile: no FROM node:X.Y.Z-bookworm builder-stage line found." >&2
    return 1
  fi
  if [ "$builder_node" != "$proto_node" ]; then
    echo "::error::ts/Dockerfile builder pins Node ${builder_node} but .prototools pins ${proto_node}." >&2
    return 1
  fi
  # pnpm is a THIRD pin, alongside Node: .prototools names the exact version corepack must
  # activate, and a drift here would build the lockfile-frozen install with a pnpm the repo does
  # not pin, even though the install itself still succeeds.
  builder_pnpm="$(sed -n 's/.*corepack prepare pnpm@\([0-9.]*\).*/\1/p' "$df" | sed -n 1p)"
  if [ -z "$builder_pnpm" ]; then
    echo "::error::ts/Dockerfile: no 'corepack prepare pnpm@X.Y.Z' line found." >&2
    return 1
  fi
  if [ "$builder_pnpm" != "$proto_pnpm" ]; then
    echo "::error::ts/Dockerfile pins pnpm ${builder_pnpm} but .prototools pins ${proto_pnpm}." >&2
    return 1
  fi
  # SMA-513 final review I3: both base images are digest-pinned, and the digest is asserted, the
  # way assert_pins asserts it on the rs builder. Without this, deleting `@sha256:…` or swapping
  # `:nonroot@sha256:…` for `:latest` left every row above green. Code compiled in the builder
  # stage goes into /app, so the builder's digest matters as much as the runtime's.
  # `grep -c` over the FILE, not `grep -q` from a pipe: rc 1 (no match) prints 0 and is folded
  # into the count, and rc 2 (unreadable file) also leaves 0, so both fail closed below.
  # The two pin regexes are locals because S-FROM below reads them a second time, on the
  # normalised file, so the count of FROM lines and the pins read the same view (SMA-670 D6).
  local n_runtime_pin n_builder_pin rt_pin_re bd_pin_re
  rt_pin_re='^FROM gcr\.io/distroless/nodejs[0-9]+-debian13:nonroot@sha256:[0-9a-f]{64}([[:space:]]|$)'
  bd_pin_re='^FROM node:[0-9]+\.[0-9]+\.[0-9]+-bookworm@sha256:[0-9a-f]{64}[[:space:]]+AS[[:space:]]+builder([[:space:]]|$)'
  n_runtime_pin="$(grep -cE "$rt_pin_re" "$df")" || n_runtime_pin=0
  if [ "${n_runtime_pin:-0}" -ne 1 ]; then
    echo "::error::ts/Dockerfile: the runtime FROM line must be exactly one gcr.io/distroless/nodejsNN-debian13:nonroot@sha256:<64 hex> — a missing digest or a different tag leaves the runtime base unpinned." >&2
    return 1
  fi
  n_builder_pin="$(grep -cE "$bd_pin_re" "$df")" || n_builder_pin=0
  if [ "${n_builder_pin:-0}" -ne 1 ]; then
    echo "::error::ts/Dockerfile: the builder FROM line must be exactly one node:X.Y.Z-bookworm@sha256:<64 hex> AS builder — without the digest, the code compiled into /app comes from an unpinned image." >&2
    return 1
  fi

  # S-DIRECTIVE (SMA-670 D6). On the RAW file, because a parser directive decides how the
  # normaliser below must read the file. Only the comment lines before the first line that is not a
  # comment can be directives. A `# syntax=` makes BuildKit pull an unpinned frontend image, and an
  # `# escape=` changes the continuation character that the normaliser joins on. The match is
  # case-insensitive, because Docker reads directives case-insensitively. awk reads the FILE, not a
  # pipe, and it has no `exit`, so it reads its whole input.
  local directive directive_rc=0
  directive="$(awk 'done { next } !/^[[:space:]]*#/ { done = 1; next } { l = tolower($0) } l ~ /^#[[:space:]]*(syntax|escape|check)[[:space:]]*=/ { print; done = 1 }' "$df")" || directive_rc=$?
  if [ "$directive_rc" -ne 0 ]; then
    echo "::error::assert_console_pins: awk exited ${directive_rc} while reading ts/Dockerfile's parser directives; the directive check could not run." >&2
    return 1
  fi
  if [ -n "$directive" ]; then
    echo "::error::ts/Dockerfile starts with a parser directive (${directive}); a '# syntax=' pulls an unpinned BuildKit frontend and '# escape=' changes how this check reads the file — remove it." >&2
    return 1
  fi

  # The checks below read a NORMALISED copy of ts/Dockerfile, written to a temp file, never a
  # here-string: Homebrew bash 5 deadlocks on a here-string over 512 bytes on the development Mac
  # (CLAUDE.md, SMA-612). The normalisation follows assert_pins: `\`-continued lines are joined
  # into one, so a flag or an assignment on a continuation line is seen on its instruction's line.
  # Comment lines are dropped FIRST, because Docker drops them too, including a comment line in
  # the middle of a continuation; dropping them also means a comment that mentions PAIGASUS_ or
  # --frozen-lockfile can neither false-red nor false-green either check.
  local norm norm_rc=0
  norm="$(mktemp "${TMPDIR:-/tmp}/paigasus-console-pins.XXXXXX")" || norm=""
  if [ -z "$norm" ]; then
    echo "::error::assert_console_pins: mktemp failed; the ENV/ARG and --frozen-lockfile checks could not run." >&2
    return 1
  fi
  awk '/^[[:space:]]*#/ { next } /\\[[:space:]]*$/ { sub(/\\[[:space:]]*$/, " "); printf "%s", $0; next } { print }' "$df" > "$norm" || norm_rc=$?
  if [ "$norm_rc" -ne 0 ]; then
    rm -f "$norm"
    echo "::error::assert_console_pins: awk exited ${norm_rc} while normalising ts/Dockerfile; the ENV/ARG and --frozen-lockfile checks could not run." >&2
    return 1
  fi

  # A PAIGASUS_ assignment on an ENV or ARG instruction, in any position on the (joined)
  # instruction: a later variable on a multi-variable ENV line (ts/Dockerfile's own house style),
  # a continuation line, an indented instruction, or an ARG. The instruction keyword matches
  # case-insensitively, because Docker parses `env` and `ENV` the same; PAIGASUS_ stays
  # case-sensitive, as IAM_/GATEWAY_ do in assert_pins. This check reads ENV and ARG only. A
  # PAIGASUS_ in a RUN, COPY, ADD or ONBUILD step or in a heredoc body is S-PAIGASUS's job, below.
  local n_baked baked_rc=0
  n_baked="$(grep -cE '^[[:space:]]*([Ee][Nn][Vv]|[Aa][Rr][Gg])[[:space:]]+.*PAIGASUS_' "$norm")" || baked_rc=$?
  if [ "$baked_rc" -gt 1 ]; then
    rm -f "$norm"
    echo "::error::assert_console_pins: grep exited ${baked_rc} on the normalised ts/Dockerfile; the PAIGASUS_* check could not run." >&2
    return 1
  fi
  if [ "${n_baked:-0}" -ne 0 ]; then
    echo "::error::ts/Dockerfile bakes a PAIGASUS_* env var; console config is deployment-varying and must stay runtime-only. The joined instruction(s) follow." >&2
    grep -nE '^[[:space:]]*([Ee][Nn][Vv]|[Aa][Rr][Gg])[[:space:]]+.*PAIGASUS_' "$norm" >&2 || true
    rm -f "$norm"
    return 1
  fi

  # S-FROM (SMA-670 gap 2a, D6). Every image that the build reads must be one of the two
  # digest-pinned FROM images. So the normalised file holds exactly two FROM instructions, and each
  # one matches one of the two pin regexes above. An extra stage, an unpinned stage, or a `from`
  # instruction in lower case all red here. The count and the pins read the SAME normalised view.
  local from_lines from_rc=0 n_from n_from_bad from_bad_lines from_bad_rc=0
  from_lines="$(grep -E '^[[:space:]]*[Ff][Rr][Oo][Mm][[:space:]]' "$norm")" || from_rc=$?
  if [ "$from_rc" -gt 1 ]; then
    rm -f "$norm"
    echo "::error::assert_console_pins: grep exited ${from_rc} on the normalised ts/Dockerfile; the FROM check could not run." >&2
    return 1
  fi
  # printf into grep -c reads the whole input: grep -c is not an early-exit reader.
  n_from="$(printf '%s\n' "$from_lines" | grep -c .)" || n_from=0
  # The -vE grep is captured on its own, and its rc is read before grep -c runs. Piping the two
  # greps together lets `pipefail` report grep -c's rc, which is always 0 or 1. A real failure
  # (rc > 1) in the -vE grep was then folded into "no bad lines" (SMA-670, S-HCTIMEOUT precedent).
  from_bad_lines="$(printf '%s\n' "$from_lines" | grep -vE "$rt_pin_re|$bd_pin_re")" || from_bad_rc=$?
  if [ "$from_bad_rc" -gt 1 ]; then
    rm -f "$norm"
    echo "::error::assert_console_pins: grep exited ${from_bad_rc} on the FROM lines; the pinned-stage check could not run." >&2
    return 1
  fi
  n_from_bad="$(printf '%s\n' "$from_bad_lines" | grep -c .)" || n_from_bad=0
  if [ "$n_from" -ne 2 ] || [ "$n_from_bad" -ne 0 ]; then
    echo "::error::ts/Dockerfile has ${n_from} FROM instruction(s), or a FROM that is not one of the two digest-pinned stages (the node builder and the distroless runtime); an extra or unpinned stage pulls an unpinned image into the build. The FROM lines of the normalised file follow." >&2
    printf '%s\n' "$from_lines" >&2
    rm -f "$norm"
    return 1
  fi

  # S-COPYFROM (SMA-670 D6). A `--from=<image>` pulls an image that no FROM line pins. So every
  # `--from=` value (COPY --from=) and every `from=` inside a `--mount=` argument (RUN --mount=…)
  # must name the builder stage or the named build context `bindings`. Each extraction is guarded:
  # grep rc 1 is "none found", and only rc > 1 is a failure.
  local cf_from cf_from_rc=0 cf_mount cf_mount_rc=0 cf_values cf_bad cf_v
  local cf_extract cf_extract_rc=0 cf_bad_rc=0
  cf_from="$(grep -oE -- '--from=[^[:space:],]+' "$norm")" || cf_from_rc=$?
  cf_mount="$(grep -oE -- '--mount=[^[:space:]]+' "$norm")" || cf_mount_rc=$?
  if [ "$cf_from_rc" -gt 1 ] || [ "$cf_mount_rc" -gt 1 ]; then
    rm -f "$norm"
    echo "::error::assert_console_pins: grep exited ${cf_from_rc}/${cf_mount_rc} on the normalised ts/Dockerfile; the --from= check could not run." >&2
    return 1
  fi
  # grep rc 1 below means "no value at all" or "no bad value", and both leave the variable empty,
  # which is the correct reading. `from=` also finds the value inside each `--from=` match. Each
  # grep is captured on its own, and its rc is read before the next step runs. Piping them together
  # lets `pipefail` report only the LAST command's rc, so a real failure (rc > 1) in an earlier
  # grep was folded into "no bad value" (SMA-670, S-HCTIMEOUT precedent).
  cf_extract="$(printf '%s\n' "$cf_from" "$cf_mount" | grep -oE 'from=[^[:space:],]+')" || cf_extract_rc=$?
  if [ "$cf_extract_rc" -gt 1 ]; then
    rm -f "$norm"
    echo "::error::assert_console_pins: grep exited ${cf_extract_rc} on the --from= values; the --from= check could not run." >&2
    return 1
  fi
  cf_values="$(printf '%s\n' "$cf_extract" | sed 's/^from=//')" || cf_values=""
  cf_bad="$(printf '%s\n' "$cf_values" | grep -vxE 'builder|bindings')" || cf_bad_rc=$?
  if [ "$cf_bad_rc" -gt 1 ]; then
    rm -f "$norm"
    echo "::error::assert_console_pins: grep exited ${cf_bad_rc} on the --from= values; the --from= check could not run." >&2
    return 1
  fi
  if [ -n "$cf_bad" ]; then
    while IFS= read -r cf_v; do
      echo "::error::ts/Dockerfile reads from '${cf_v}', which is not the builder stage or the bindings context; a --from=<image> pulls an image that no FROM line pins." >&2
    done < <(printf '%s\n' "$cf_bad")
    rm -f "$norm"
    return 1
  fi

  # S-PAIGASUS (SMA-670 gap 2c, the text half). The ENV/ARG check above has passed, so every
  # PAIGASUS_ that is left is outside an ENV or ARG instruction: a RUN, COPY, ADD or ONBUILD step,
  # a heredoc body line, or a continuation that the normaliser does not join (a blank line inside
  # an ENV value). None may name PAIGASUS_ at all. There is no PAIGASUS_COMPILED_* exemption:
  # ts/Dockerfile never writes those values, createNextConfig does (SMA-670 D7). Comment lines
  # cannot trigger this, because the normaliser dropped them. The lines are printed without line
  # numbers, because a normalised line number is not a ts/Dockerfile line number.
  local n_named named_rc=0
  n_named="$(grep -c 'PAIGASUS_' "$norm")" || named_rc=$?
  if [ "$named_rc" -gt 1 ]; then
    rm -f "$norm"
    echo "::error::assert_console_pins: grep exited ${named_rc} on the normalised ts/Dockerfile; the PAIGASUS_ outside ENV/ARG check could not run." >&2
    return 1
  fi
  if [ "${n_named:-0}" -ne 0 ]; then
    echo "::error::ts/Dockerfile names PAIGASUS_ outside an ENV/ARG instruction (a RUN, COPY, ADD or ONBUILD step, or a heredoc body); console config is deployment-varying and must stay runtime-only. The line(s) of the normalised file follow." >&2
    grep 'PAIGASUS_' "$norm" >&2 || true
    rm -f "$norm"
    return 1
  fi

  # EVERY `pnpm install` invocation carries --frozen-lockfile, not only the first one found. Each
  # invocation is cut at the next `&&`, `;` or `|`, so two installs chained in one RUN are two
  # invocations here. `--frozen-lockfile` must stand as a bare flag. Any `--frozen-lockfile=<value>`
  # form (`=false` switches it off) and `--no-frozen-lockfile` are rejected outright, even beside
  # a bare flag, so the check never has to decide which of two conflicting flags pnpm obeys.
  #
  # S-INSTALL (SMA-670 gap 2b). The extraction takes EVERY pnpm invocation first, from the word
  # `pnpm` to the next `&&`, `;` or `|`. awk then splits each one into whitespace-separated tokens
  # and keeps it when a token is exactly `install`, `i`, `install-test` or `it`. So
  # `pnpm --filter x install`, `pnpm -C ts i` and a bare `pnpm i` are installs, and `pnpm info`,
  # `pnpm import`, `pnpm init` and `pnpm exec next build` are not. awk tokens, not `\b`, `\<` or
  # `\>`: those are not POSIX ERE, and BSD grep and GNU grep read them differently. Each token
  # loses its quote, backtick and parenthesis characters before the compare, so
  # `sh -c "pnpm install"` stays an install, as it was under the old `pnpm[[:space:]]+install`
  # match (MEASURED: without the strip the token is `install"` and the install is missed). The awk
  # has no `exit`, so it reads its whole input. `\047` is the single quote.
  local inv inv_rc=0 inst n_inst n_frozen n_unfrozen
  inv="$(grep -oE '(^|[^[:alnum:]_./-])pnpm([[:space:]][^&;|]*)?' "$norm")" || inv_rc=$?
  rm -f "$norm"
  if [ "$inv_rc" -gt 1 ]; then
    echo "::error::assert_console_pins: grep exited ${inv_rc} on the normalised ts/Dockerfile; the --frozen-lockfile check could not run." >&2
    return 1
  fi
  inst="$(printf '%s\n' "$inv" | awk '{ for (i = 1; i <= NF; i++) { t = $i; gsub(/["\047()`]/, "", t); if (t == "install" || t == "i" || t == "install-test" || t == "it") { print; next } } }')" || inst=""
  if [ -z "$inst" ]; then
    echo "::error::ts/Dockerfile: no 'pnpm install'/'pnpm i' instruction found; the image would not be built from the committed lockfile." >&2
    return 1
  fi
  # printf into grep -c reads the whole input: grep -c is not an early-exit reader.
  n_inst="$(printf '%s\n' "$inst" | grep -c .)" || n_inst=0
  n_frozen="$(printf '%s\n' "$inst" | grep -cE -- '--frozen-lockfile([[:space:]]|$)')" || n_frozen=0
  n_unfrozen="$(printf '%s\n' "$inst" | grep -cE -- '--frozen-lockfile=|--no-frozen-lockfile')" || n_unfrozen=0
  if [ "$n_unfrozen" -ne 0 ] || [ "$n_frozen" -ne "$n_inst" ]; then
    echo "::error::ts/Dockerfile: ${n_frozen} of ${n_inst} 'pnpm install'/'pnpm i' invocation(s) carry --frozen-lockfile, and ${n_unfrozen} switch it off; every install must be frozen, or the image would not be built from the committed lockfile. The invocations follow." >&2
    printf '%s\n' "$inst" >&2
    return 1
  fi

  # S-HCTIMEOUT (SMA-670 D2). On the RAW file. The healthcheck printf line must hold exactly one
  # AbortSignal.timeout(<ms>), the HEALTHCHECK instruction must hold --timeout=<s>s, and the signal
  # must fire before Docker kills the probe. Without the signal, a server that accepts the
  # connection and never answers hangs the probe until Docker kills it, and only undici's 300 s
  # headersTimeout bounds a `docker exec` of the same program. ts/Dockerfile must also hold exactly
  # one HEALTHCHECK instruction (SMA-670 review finding 3): Docker obeys only the LAST one, and the
  # read below always takes the FIRST, so a second instruction would check the wrong timeout.
  local hc_line hc_line_rc=0 n_hc_line sig_grep sig_grep_rc=0 n_sig sig_ms
  local hc_instr hc_instr_rc=0 n_hc_instr to_grep to_grep_rc=0 hc_to_s
  hc_line="$(grep -E '^RUN printf .*> /app/healthcheck\.mjs$' "$df")" || hc_line_rc=$?
  if [ "$hc_line_rc" -gt 1 ]; then
    echo "::error::assert_console_pins: grep exited ${hc_line_rc} on ts/Dockerfile; the healthcheck timeout check could not run." >&2
    return 1
  fi
  n_hc_line="$(printf '%s\n' "$hc_line" | grep -c .)" || n_hc_line=0
  # Each grep below is captured on its own, and its rc is read before the next one runs (SMA-670
  # review finding 4): piping two greps together lets `pipefail` report the RIGHTMOST one's rc, so
  # a real failure (rc > 1) in the first grep of the pair was silently folded into "no match".
  sig_grep="$(printf '%s\n' "$hc_line" | grep -oE 'AbortSignal\.timeout\([0-9]+\)')" || sig_grep_rc=$?
  if [ "$sig_grep_rc" -gt 1 ]; then
    echo "::error::assert_console_pins: grep exited ${sig_grep_rc} on the healthcheck printf line; the healthcheck timeout check could not run." >&2
    return 1
  fi
  n_sig="$(printf '%s\n' "$sig_grep" | grep -c .)" || n_sig=0
  sig_ms="$(printf '%s\n' "$hc_line" | sed -n 's/.*AbortSignal\.timeout(\([0-9][0-9]*\)).*/\1/p' | sed -n 1p)" || sig_ms=""
  hc_instr="$(grep -E '^[[:space:]]*HEALTHCHECK[[:space:]]' "$df")" || hc_instr_rc=$?
  if [ "$hc_instr_rc" -gt 1 ]; then
    echo "::error::assert_console_pins: grep exited ${hc_instr_rc} on ts/Dockerfile; the healthcheck timeout check could not run." >&2
    return 1
  fi
  n_hc_instr="$(printf '%s\n' "$hc_instr" | grep -c .)" || n_hc_instr=0
  if [ "$n_hc_instr" -ne 1 ]; then
    echo "::error::ts/Dockerfile holds ${n_hc_instr} HEALTHCHECK instructions; exactly one is required, because Docker obeys only the LAST one and this check reads the FIRST." >&2
    return 1
  fi
  to_grep="$(printf '%s\n' "$hc_instr" | grep -oE -- '--timeout=[0-9]+s')" || to_grep_rc=$?
  if [ "$to_grep_rc" -gt 1 ]; then
    echo "::error::assert_console_pins: grep exited ${to_grep_rc} on the HEALTHCHECK instruction; the healthcheck timeout check could not run." >&2
    return 1
  fi
  hc_to_s="$(printf '%s\n' "$to_grep" | sed -n 's/^--timeout=\([0-9]*\)s$/\1/p' | sed -n 1p)" || hc_to_s=""
  # SMA-670 review finding 1: refuse a --timeout value of more than 5 digits before it is read as
  # an arithmetic operand, so the multiplication below cannot overflow. The same `case` also
  # catches a LEADING ZERO (--timeout=08s): bash reads a leading 0 as an octal prefix, `08` is not
  # a valid octal digit, and the bare `$((hc_to_s * 1000))` this replaces threw and aborted the
  # whole script with no ::error:: line at all.
  case "$hc_to_s" in
    ??????*)
      echo "::error::ts/Dockerfile's HEALTHCHECK --timeout=${hc_to_s}s has more than 5 digits, which is not a sane seconds value; the healthcheck timeout check could not run." >&2
      return 1
      ;;
  esac
  if [ "$n_hc_line" -ne 1 ] || [ "$n_sig" -ne 1 ] || [ -z "$sig_ms" ] || [ -z "$hc_to_s" ] \
    || [ "$sig_ms" -ge $((10#$hc_to_s * 1000)) ]; then
    echo "::error::ts/Dockerfile's healthcheck.mjs fetch has no AbortSignal.timeout(<ms>) below the HEALTHCHECK --timeout (found: ${n_hc_line} healthcheck printf line(s), ${n_sig} signal(s), signal ${sig_ms:-<none>} ms, HEALTHCHECK --timeout ${hc_to_s:-<none>} s; only a --timeout=<N>s value in whole seconds is read); without it, a server that stops answering hangs the probe until Docker kills it." >&2
    return 1
  fi
  echo "  ts/Dockerfile: distroless Node ${base_major} and builder Node ${builder_node}/pnpm ${builder_pnpm} match .prototools, both FROM lines digest-pinned, no parser directive, exactly 2 FROM stages, every --from= is builder/bindings, no PAIGASUS_* anywhere, all ${n_inst} pnpm install(s) --frozen-lockfile, healthcheck signal ${sig_ms} ms < --timeout=${hc_to_s}s"
}

# Writes the chisel package list that a build log names into $2, and fails when it is empty
# (SMA-500 fix-round 1: an empty manifest answers nothing when someone asks which libc shipped).
extract_chisel_manifest() {
  local build_log="$1" out="$2"
  grep -oE 'Fetching pool/[^ ]+\.deb' "$build_log" | sort -u > "$out" || true
  if [ ! -s "$out" ]; then
    echo "::error::$(basename "$out") is empty; the package-fetch log format may have changed — update the grep pattern in ci/images/run.sh." >&2
    return 1
  fi
}

# SMA-875. Exit 0 when the build log holds at least one BuildKit error summary header of a
# `rootfs` step, otherwise exit 1. A header line starts with ` > [rootfs N/M] ` (or with
# ` > [linux/<arch> rootfs N/M] ` in a multi-platform build). Other summary blocks in the same log
# do not matter. A vertex progress line (`#12 [rootfs 2/4] RUN …`) and the final stage's
# `COPY --from=rootfs` do not match. The pattern comes from the real logs in
# ci/images/fixtures/build-retry/. Do not loosen the anchor.
rootfs_step_failed() {
  grep -qE '^ > \[(linux/[^ ]+ )?rootfs [0-9]+/[0-9]+\] ' "$1"
}

# SMA-875. build_rs_with_retry <log> <docker buildx build args…> — runs
# `docker buildx build --progress=plain <args…>` and writes its output to <log> and to stdout. The
# function adds `--progress=plain` itself, so a caller must not pass it. When an attempt fails in
# the `rootfs` stage (its network calls to the Ubuntu archive and to GitHub) and attempts remain,
# it prints a warning, waits, and starts the build again. Every other failure returns at once.
# It returns 0, or the docker status of the last attempt. <log> holds the last attempt only.
build_rs_with_retry() {
  local log="$1" attempt=1 rc pause line
  shift
  while :; do
    : > "$log"
    # The capture form keeps the docker status under `set -e` and `pipefail`. Do not change it to
    # `…; rc=$?`, `if …; then …; fi; rc=$?` or `… || true; rc=${PIPESTATUS[0]}` (SMA-875 spec B).
    rc=0; docker buildx build --progress=plain "$@" 2>&1 | tee "$log" || rc=$?
    if [ "$rc" -eq 0 ]; then
      if ! grep -qE '^#[0-9]+ \[(linux/[^ ]+ )?rootfs [0-9]+/[0-9]+\] ' "$log"; then
        echo "::warning::the rs image build log holds no '#N [rootfs N/M]' line; the BuildKit log format may have changed, and then build_rs_with_retry in ci/images/run.sh cannot see a rootfs failure" >&2
      fi
      return 0
    fi
    if [ "$attempt" -lt "$RS_BUILD_ATTEMPTS" ] && rootfs_step_failed "$log"; then
      pause="${RS_BUILD_PAUSES[attempt-1]}"
      line="$(grep -E '^ > \[(linux/[^ ]+ )?rootfs [0-9]+/[0-9]+\] ' "$log" | sed -n 1p)"
      echo "::warning::rs image build attempt ${attempt} of ${RS_BUILD_ATTEMPTS} failed in the rootfs stage: ${line}; retrying in ${pause} s" >&2
      sleep "$pause"
      attempt=$((attempt + 1))
      continue
    fi
    return "$rc"
  done
}

# SMA-875: the self-test of rs/docker/chisel-dpkg-status.sh. It builds the chisel-dpkg-status-test
# stage of rs/Dockerfile, which needs the rootfs stage, so it goes through build_rs_with_retry.
# --no-cache-filter makes the test RUN on every build.
chisel_self_test() {
  local build_log
  build_log="$(mktemp "${TMPDIR:-/tmp}/paigasus-build-chisel-self-test.XXXXXX")"
  # The trap disarms itself, as in build_oci_service (SMA-688).
  trap 'rm -f "$build_log"; trap - RETURN' RETURN
  echo "== chisel dpkg status self-test =="
  build_rs_with_retry "$build_log" \
    --no-cache-filter=chisel-dpkg-status-test \
    --target chisel-dpkg-status-test \
    -f "$ROOT/rs/Dockerfile" \
    "$ROOT/rs"
}

# The version that the image's version label must equal, read from the chain's version file
# (ci/images/chains.toml). SMA-688: a console key reads the top-level "version" of its
# package.json. The sed reads the two-space-indented top-level key only; release_plan.py reads
# the same value with a JSON parser, and the publish job's label compare fails when the two
# disagree.
version_for() {
  local key="$1" kind file v
  kind="$(kind_for_key "$key")"
  if [ "$kind" = cargo ]; then
    file="rs/crates/services/$(crate_for "$key")/Cargo.toml"
    v="$(sed -n 's/^version = "\([0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*\)"$/\1/p' "$ROOT/$file" | sed -n 1p)"
  else
    file="ts/apps/$(app_for "$(zone_for_key "$key")")/package.json"
    v="$(sed -n 's/^  "version": "\([0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*\)",\{0,1\}$/\1/p' "$ROOT/$file" | sed -n 1p)"
  fi
  if [ -z "$v" ]; then
    echo "::error::no literal MAJOR.MINOR.PATCH version line in ${file}" >&2
    return 1
  fi
  echo "$v"
}

build_one() {
  local service="$1" crate tag build_log
  crate="$(crate_for "$service")"
  tag="${REGISTRY}/${crate}:${REVISION}"
  # SMA-921: the sidecar runs as uid 65533, because it refuses the worker uid 65532. The build
  # argument is passed for that key only, so the other images keep the Dockerfile default 65532.
  local run_uid_args=()
  if [ "$service" = egress-proxy ]; then run_uid_args=(--build-arg "RUN_UID=65533"); fi
  # mktemp, not a fixed /tmp/paigasus-build-${service}.log: a predictable path in a
  # world-writable directory, written with `tee`, is a symlink-attack target. Reused for both
  # the `tee` below and the chisel-manifest grep, then removed once both are done. The X's stay
  # at the very end of the template (no trailing suffix after them): BSD/macOS mktemp only
  # substitutes a run of trailing X's, unlike GNU mktemp which also accepts one after them.
  build_log="$(mktemp "${TMPDIR:-/tmp}/paigasus-build-${service}.XXXXXX")"
  trap 'rm -f "$build_log"' RETURN
  echo "== build ${crate} =="
  # SMA-875: build_rs_with_retry runs the build and retries it when the `rootfs` stage fails. It
  # adds --progress=plain itself, so this call does not pass it.
  # --progress=plain so chisel's `Fetching pool/...` lines are capturable below: they name the
  # exact archive package versions this image resolved, which `chisel cut` re-resolves against
  # the LIVE archive on every build (SMA-500 limitation 2).
  # --no-cache-filter=rootfs: the `rootfs` stage never references ARG BIN, so it is
  # byte-identical between the iam and gateway builds — BuildKit would otherwise cache-hit it
  # for whichever service builds SECOND in a `build all` run, leaving that service's manifest
  # silently empty even on a stone-cold runner (SMA-500 fix-round 1). Forcing this one stage to
  # always re-execute is what the comment above already assumed ("re-resolves ... on every
  # build") and costs one small apt/chisel fetch, not a rebuild of the (cache-mounted) Rust
  # compile.
  # `docker buildx build`, not bare `docker build` (SMA-658 PR1 CI fix): plain `docker build` is
  # not guaranteed to route through the builder that `docker buildx use` (what
  # docker/setup-buildx-action selects) made current — build_oci below hit exactly this gap, so
  # both build paths now say `buildx` explicitly. See build_oci's comment for the measured proof.
  # --load: docker/setup-buildx-action makes a `docker-container` builder CURRENT, and that
  # driver does not reliably auto-load its output into the local `docker images` store on every
  # Docker version (it happens to on 29.6.2, but the CI runner's version is not guaranteed to
  # match). Without --load the failure mode is silent here and loud at the first `docker run`
  # below ("No such image"). Under the plain `docker` driver (no buildx container) --load is a
  # no-op-safe `--output=type=docker`, so it costs nothing locally.
  build_rs_with_retry "$build_log" \
    --no-cache-filter=rootfs \
    --load \
    -f "$ROOT/rs/Dockerfile" \
    --build-arg "BIN=${crate}" \
    ${run_uid_args[@]+"${run_uid_args[@]}"} \
    --label "org.opencontainers.image.title=${crate}" \
    --label "org.opencontainers.image.description=Paigasus ${service} service" \
    --label "org.opencontainers.image.source=https://github.com/SMK1085/paigasus-core" \
    --label "org.opencontainers.image.revision=${REVISION}" \
    --label "org.opencontainers.image.licenses=Apache-2.0" \
    -t "$tag" -t "${crate}:dev" \
    "$ROOT/rs"
  extract_chisel_manifest "$build_log" "$ROOT/chisel-manifest-${service}.txt"
  echo "  built ${tag}"
}

app_for() {
  case "$1" in
    iam)     echo "iam-console" ;;
    gateway) echo "gateway-console" ;;
    agents)  echo "agents-console" ;;
    *) echo "unknown console: $1" >&2; return 1 ;;
  esac
}

base_path_for() {
  case "$1" in
    iam)     echo "/iam" ;;
    gateway) echo "/gateway" ;;
    agents)  echo "/agents" ;;
    *) echo "unknown console: $1" >&2; return 1 ;;
  esac
}

# A route INSIDE that zone's `(console)` route group, relative to its basePath (SMA-634). Two rows
# of smoke_consoles use it. The cookie-less row proves only that proxy.ts gates the zone: the
# proxy redirects a request with no session cookie before Next routes it, so that row loads no
# kernel code. The kernel route row (console_kernel_route_row, SMA-675) sends a seeded session.
# Then the `(console)` layout runs, and it imports @paigasus/console-core, which evaluates the
# kernel's wasm at module scope. The kernel control row proves that the route row reds when the
# wasm cannot load.
#
# PER ZONE, and not `/orgs` for both. gateway-console has no `/orgs` page at all — its zone overview
# is `(console)/overview/page.tsx`, and its only `orgs` routes are parameterised
# (`orgs/[org]`). `/gateway/orgs` therefore answered 404, from the ROOT not-found, with the
# `(console)` layout never evaluated — and the probe's old "any non-5xx passes" rule read that as a
# pass. A zone added here needs a route of its own; there is no default on purpose.
console_probe_path_for() {
  case "$1" in
    iam)     echo "/orgs" ;;
    gateway) echo "/overview" ;;
    agents)  echo "/overview" ;;
    *) echo "unknown console: $1" >&2; return 1 ;;
  esac
}

# console_other_base_paths <zones_json> <own_base_path> (SMA-799): every base path of the zone map
# except the own one, in map order, separated by one space. Step 4 of smoke_consoles probes each of
# them. It fails closed: an entry that is not a base path, a map without the own path, or a map with
# no other path is an error, because an empty list would turn step 4 into a check of nothing. The
# map is the flat literal of smoke_consoles, so a plain split at each comma is enough.
console_other_base_paths() {
  local rest="$1" own="$2" pair path found=0 out=""
  rest="${rest#\{}"
  rest="${rest%\}}"
  while [ -n "$rest" ]; do
    pair="${rest%%,*}"
    if [ "$pair" = "$rest" ]; then rest=""; else rest="${rest#*,}"; fi
    path="${pair#*:}"
    path="${path#\"}"
    path="${path%\"}"
    case "$path" in
      /|/*[!a-z0-9/-]*) path="" ;;
      /*) ;;
      *) path="" ;;
    esac
    if [ -z "$path" ]; then
      echo "::error::smoke_consoles: the zone map entry '${pair}' is not a base path — the other-zone probes cannot be made." >&2
      return 1
    fi
    if [ "$path" = "$own" ]; then found=1; else out="${out}${out:+ }${path}"; fi
  done
  if [ "$found" -ne 1 ]; then
    echo "::error::smoke_consoles: the zone map does not hold the own base path '${own}' — the other-zone probes cannot be made." >&2
    return 1
  fi
  if [ -z "$out" ]; then
    echo "::error::smoke_consoles: the zone map holds no other base path than '${own}' — the other-zone probes would check nothing." >&2
    return 1
  fi
  printf '%s\n' "$out"
}

# There is no --no-cache-filter here. That flag exists on build_one because rs/Dockerfile's
# rootfs stage is byte-identical between services and BuildKit would cache-hit it, leaving the
# second service's chisel manifest empty. Every stage in ts/Dockerfile references APP, so no
# stage is shared between the console builds and there is nothing to force.
# `docker buildx build`, not bare `docker build`, for the same reason as build_one: on the
# GitHub-hosted runner a bare `docker build` does not reliably route through the builder that
# docker/setup-buildx-action made current (SMA-658, measured; see build_oci's comment). On this
# development Mac `docker build` is itself an alias for buildx, so a local run cannot show the gap.
# SMA-634: the console install now reaches @paigasus/kernel, whose two `file:` dependencies live
# under rs/crates/bindings — outside the ts/ build context. They arrive through a NAMED context.
# It is rooted at rs/crates/bindings, not at rs/: a sub-directory context carries no .dockerignore
# of its own, so it needs no edit of rs/.dockerignore (which excludes **/*.wasm) and it cannot
# upload rs/target/. The path is $ROOT-anchored, like every other path here, so the function does
# not depend on the caller's working directory. Without the flag the build fails in a recognisable
# way: `COPY --from=bindings` reads `bindings` as an image reference.
build_console_one() {
  local service="$1" app base_path tag
  app="$(app_for "$service")"
  base_path="$(base_path_for "$service")"
  tag="${REGISTRY}/paigasus-${app}:${REVISION}"
  echo "== build ${app} =="
  docker buildx build \
    --progress=plain \
    --load \
    -f "$ROOT/ts/Dockerfile" \
    --build-context "bindings=$ROOT/rs/crates/bindings" \
    --build-arg "APP=${app}" \
    --build-arg "BASE_PATH=${base_path}" \
    --label "org.opencontainers.image.title=paigasus-${app}" \
    --label "org.opencontainers.image.description=Paigasus ${service} console" \
    --label "org.opencontainers.image.source=https://github.com/SMK1085/paigasus-core" \
    --label "org.opencontainers.image.revision=${REVISION}" \
    --label "org.opencontainers.image.licenses=Apache-2.0" \
    -t "$tag" -t "${app}:dev" \
    "$ROOT/ts"
  echo "  built ${tag}"
}

# SMA-658: the release build. The same image as build_one, exported as an OCI ARCHIVE instead of
# being loaded, so its bytes (and so its digest) are fixed before anything is pushed.
# --provenance=false --sbom=false: buildx would otherwise wrap the image in an index with its own
# attestation manifests; the release path attests through GitHub instead (spec D4).
# name=<crate>:dev: records the image's own identity inside the archive; load_oci tags it as
# whatever name its caller passes (smoke expects <crate>:dev), by digest, not from this name.
#
# `docker buildx build`, never bare `docker build` (SMA-658 PR1 CI fix, PR 270). MEASURED on the
# GitHub-hosted runner: bare `docker build --output type=oci,...` failed with "OCI exporter is
# not supported for the docker driver", although images.yml already runs
# docker/setup-buildx-action, which creates a `docker-container` builder and switches to it
# (`use: true`, its default). The action's own docs describe that switch as making the builder
# current "for subsequent docker buildx commands", not for the classic `docker build` CLI path —
# and Docker's own exporter docs are explicit: "The docker driver doesn't support these
# exporters. You must use docker-container or some other driver." So on this runner, plain
# `docker build` resolved to the classic `docker` driver regardless of the builder
# docker/setup-buildx-action had selected, and the OCI exporter has no path there. Spelling the
# command as `docker buildx build` removes that ambiguity: it always talks to buildx and always
# uses the current builder — the `docker-container` one in CI (OCI export works, per Docker's
# docs), and whatever builder is current locally (unchanged behaviour there: Docker Desktop
# already aliases `docker build` to the same buildx call, which is how the containerd-image-store
# Mac measurement in docs/ops/RUNBOOK-containers.md was taken). Do NOT "simplify" this back to
# bare `docker build` — that is the exact regression this comment exists to prevent.
build_oci_service() {
  local service="$1" outdir="$2" crate version arch archive build_log
  crate="$(crate_for "$service")"
  version="$(version_for "$service")"
  arch="$(docker version --format '{{.Server.Arch}}')"
  mkdir -p "$outdir"
  archive="${outdir}/${crate}-${arch}.oci.tar"
  build_log="$(mktemp "${TMPDIR:-/tmp}/paigasus-build-${service}.XXXXXX")"
  # SMA-688: this trap must disarm ITSELF once it fires. build_oci_service now runs INSIDE the
  # build_oci dispatcher, not straight from the top-level case block, and a bash RETURN trap
  # stays armed for the NEXT function return too — measured: without the self-disarming
  # `trap - RETURN` here, this trap fired again when build_oci (the caller) returned, and died
  # there on `build_log: unbound variable` under `set -u`, since build_log is this function's own
  # local and is out of scope in its caller. build_one's copy of this trap needs no such fix: it
  # is still called straight from the top-level case block, one call frame up, not two.
  trap 'rm -f "$build_log"; trap - RETURN' RETURN
  # SMA-875: build_rs_with_retry adds --progress=plain itself and retries a `rootfs` stage failure.
  echo "== build-oci ${crate} ${version} (${arch}) =="
  build_rs_with_retry "$build_log" \
    --no-cache-filter=rootfs \
    --provenance=false --sbom=false \
    --output "type=oci,dest=${archive},name=${crate}:dev" \
    -f "$ROOT/rs/Dockerfile" \
    --build-arg "BIN=${crate}" \
    --label "org.opencontainers.image.title=${crate}" \
    --label "org.opencontainers.image.description=Paigasus ${service} service" \
    --label "org.opencontainers.image.source=https://github.com/SMK1085/paigasus-core" \
    --label "org.opencontainers.image.revision=${REVISION}" \
    --label "org.opencontainers.image.version=${version}" \
    --label "org.opencontainers.image.licenses=Apache-2.0" \
    "$ROOT/rs"
  extract_chisel_manifest "$build_log" "$ROOT/chisel-manifest-${service}-${arch}.txt"
  echo "  built ${archive}"
}

# SMA-688: the console release build. The same OCI transport as build_oci_service
# (--provenance=false --sbom=false, one image, no --load) and the same label set, with
# title=paigasus-<key>. It has no --no-cache-filter=rootfs and no chisel manifest: both exist for
# the chisel-cut service base only (spec § 5.1). The build inputs are build_console_one's.
build_oci_console() {
  local key="$1" outdir="$2" zone app base_path version arch archive
  zone="$(zone_for_key "$key")"
  app="$(app_for "$zone")"
  base_path="$(base_path_for "$zone")"
  version="$(version_for "$key")"
  arch="$(docker version --format '{{.Server.Arch}}')"
  mkdir -p "$outdir"
  archive="${outdir}/paigasus-${key}-${arch}.oci.tar"
  echo "== build-oci paigasus-${key} ${version} (${arch}) =="
  docker buildx build \
    --progress=plain \
    --provenance=false --sbom=false \
    --output "type=oci,dest=${archive},name=paigasus-${key}:dev" \
    -f "$ROOT/ts/Dockerfile" \
    --build-context "bindings=$ROOT/rs/crates/bindings" \
    --build-arg "APP=${app}" \
    --build-arg "BASE_PATH=${base_path}" \
    --label "org.opencontainers.image.title=paigasus-${key}" \
    --label "org.opencontainers.image.description=Paigasus ${zone} console" \
    --label "org.opencontainers.image.source=https://github.com/SMK1085/paigasus-core" \
    --label "org.opencontainers.image.revision=${REVISION}" \
    --label "org.opencontainers.image.version=${version}" \
    --label "org.opencontainers.image.licenses=Apache-2.0" \
    "$ROOT/ts"
  echo "  built ${archive}"
}

# SMA-688: the key decides the build. The dispatcher has already run the pins for this kind.
build_oci() {
  local key="$1" outdir="$2" kind
  kind="$(kind_for_key "$key")"
  if [ "$kind" = npm ]; then
    build_oci_console "$key" "$outdir"
  else
    build_oci_service "$key" "$outdir"
  fi
}

# SMA-658 spec § 4.2: the image the smoke suite tests must be the image in the archive. What a
# local image's `.Id` reports depends on the daemon's image store (measured M3, local Docker
# 29.8): the containerd store gives the MANIFEST digest, the classic store gives the CONFIG
# digest. So the check accepts the one value that matches this daemon's store, and prints every
# value once per runner so CI records M3 for each runner label.
#
# CI fix (PR 270): `docker load -i <oci-archive>` of a buildx OCI-layout archive needs the
# CONTAINERD image store to parse it. MEASURED on `ubuntu-latest` and `ubuntu-24.04-arm` (both
# arch legs): it fails with `open .../blobs/json: no such file or directory`, because those
# runners' Docker uses the CLASSIC store. It only works on this Mac because Docker Desktop uses
# the containerd store. So the archive is no longer handed to `docker load` at all — it goes
# through a throwaway local registry instead: start one (the same `registry:2` container and free
# -port pattern `start_registry`/`rehearse` below already use), push the archive with `crane push`
# (crane is proto-pinned; `rehearse` already pushes this way), then `docker pull` it back BY
# DIGEST and tag it as $name. Docker verifies the manifest bytes it downloads hash to the digest
# it was asked for and fails the pull otherwise, so a successful pull is already proof the
# manifest is intact; the store-dependent `.Id` check below then gives the SAME guarantee the old
# `docker load`-based check gave, because it is the STORE, not the ingestion path, that decides
# whether a local image's `.Id` is its manifest digest (containerd) or its config digest
# (classic) — both a `docker load` and a `docker pull` land in the same local store afterwards.
# A second `--output type=docker` export would run the smoke test on different bytes than the
# published archive, which defeats the check; skopeo's docker-daemon transport would add an
# unpinned tool. The registry (and its scratch dir) are removed in an EXIT trap so they are gone
# on every exit path, including a `set -e` abort partway through — measured: a RETURN trap, the
# pattern `build_one`/`build_oci` use for their build log, does NOT fire when `set -e` aborts a
# function from inside, only on that function's normal return, so it would leak the registry
# container on exactly the failures this check exists to catch.
#
# CI fix, PR 270: the EXIT trap must not read a variable the function it was set in declared
# `local` — a trap fires at SCRIPT exit, after the function has already returned and its locals
# have gone out of scope, so under `set -u` the trap itself dies with `reg_name: unbound
# variable` (MEASURED on all three CI legs: every one printed M3 for the first crate, then died
# on that exact line before reaching the second crate). `LOAD_OCI_REG`/`LOAD_OCI_TMPDIR` below
# are script-global instead, initialised to the empty string so `load_oci_cleanup` is a safe
# no-op for every command that never runs `load_oci` at all, and the trap that calls it is
# registered ONCE, at top level — not re-registered per call, so a second `load-oci` invocation
# in the same script process reads the same always-defined globals rather than risking a second,
# possibly stale, trap body. `load_oci` also calls `load_oci_cleanup` explicitly once it is done
# with the registry, so a normal, successful call leaves nothing behind for a second call to
# collide with; the trap remains as the backstop for a `set -e` abort or a signal before that
# point is reached.
LOAD_OCI_REG=""
LOAD_OCI_TMPDIR=""

load_oci_cleanup() {
  if [ -n "$LOAD_OCI_REG" ]; then
    docker rm -f "$LOAD_OCI_REG" >/dev/null 2>&1 || true
    LOAD_OCI_REG=""
  fi
  if [ -n "$LOAD_OCI_TMPDIR" ]; then
    rm -rf "$LOAD_OCI_TMPDIR"
    LOAD_OCI_TMPDIR=""
  fi
}
trap load_oci_cleanup EXIT

load_oci() {
  local archive="$1" name="$2" digests manifest config store driver loaded size expected
  local reg repo
  digests="$(decide oci-digests "$archive")"
  manifest="$(kv "$digests" manifest)"
  config="$(kv "$digests" config)"

  if ! command -v crane >/dev/null 2>&1; then
    echo "::error::crane is not on PATH; run 'proto install crane'" >&2
    return 2
  fi
  LOAD_OCI_REG="load-oci-registry-$$"
  reg="$(start_registry "$LOAD_OCI_REG")"
  # `127.0.0.1`, not the `localhost` `start_registry` returns (kept as-is for `rehearse`, which
  # needs it — see its own comment): measured on this Mac, `docker pull`/`docker tag` resolve
  # `localhost` to `::1` first and time out, because the registry container is published on
  # `127.0.0.1` only. `crane push` below is unaffected either way (it is given `--insecure`
  # explicitly), so using the literal IP for the whole function sidesteps the resolution order
  # entirely rather than depending on it.
  reg="${reg/localhost/127.0.0.1}"
  repo="${reg}/paigasus-load-oci"

  LOAD_OCI_TMPDIR="$(mktemp -d "${TMPDIR:-/tmp}/paigasus-load-oci.XXXXXX")"
  tar -xf "$archive" -C "$LOAD_OCI_TMPDIR"
  crane push --insecure "$LOAD_OCI_TMPDIR" "${repo}:load" >/dev/null
  rm -rf "$LOAD_OCI_TMPDIR"
  LOAD_OCI_TMPDIR=""

  docker pull "${repo}@${manifest}" >/dev/null
  docker tag "${repo}@${manifest}" "$name"

  loaded="$(docker image inspect --format '{{.Id}}' "$name")"
  size="$(docker image inspect --format '{{.Size}}' "$name")"
  driver="$(docker info --format '{{json .DriverStatus}}')"
  store="classic"
  case "$driver" in *io.containerd.snapshotter*) store="containerd" ;; esac
  expected="$config"
  [ "$store" = "containerd" ] && expected="$manifest"
  echo "M3 arch=$(docker version --format '{{.Server.Arch}}') docker=$(docker version --format '{{.Server.Version}}') store=${store} loaded_id=${loaded} manifest=${manifest} config=${config} size=${size}"
  # Clean up now rather than waiting for the script-exit trap: a successful call must not leave
  # its registry running for a SECOND `load-oci` call in the same script process to collide
  # with. The trap above stays registered as the backstop for every path that returns before
  # this line runs.
  load_oci_cleanup
  if [ "$loaded" != "$expected" ]; then
    echo "::error::${name} loaded as ${loaded} (pulled by digest via a local registry), but the ${store} store should report ${expected}: the loaded image is not the archive's image." >&2
    return 1
  fi
  echo "  ${name} is the archive's image (${store} store, loaded via a local registry)"
}

# Every container/network name carries the same $$ suffix so two concurrent
# `run.sh smoke` invocations against one daemon (this repo genuinely runs concurrent sessions
# against one checkout) never collide on a fixed literal name.
RUN_ID="$$"
NET="paigasus-smoke-${RUN_ID}"
GW_NAME="smoke-gw-${RUN_ID}"
AH_NAME="smoke-agent-host-${RUN_ID}"
AH_PG_NAME="smoke-ah-pg-${RUN_ID}"
EP_NAME="smoke-egress-proxy-${RUN_ID}"
EP_PG_NAME="smoke-ep-pg-${RUN_ID}"
EP_MIG_NAME="smoke-ep-mig-${RUN_ID}"
EP_REFUSE_NAME="smoke-ep-refuse-${RUN_ID}"
EP_KEYS="smoke-ep-keys-${RUN_ID}"
GW_KEYS="smoke-gw-keys-${RUN_ID}"
IAM_NAME="smoke-iam-${RUN_ID}"
PG_NAME="smoke-pg-${RUN_ID}"
CERTPROBE_NAME="certprobe-${RUN_ID}"
cleanup() {
  docker rm -fv "$IAM_NAME" "$GW_NAME" "$PG_NAME" "$AH_NAME" "$AH_PG_NAME" "$CERTPROBE_NAME" \
    "$EP_NAME" "$EP_PG_NAME" "$EP_MIG_NAME" "$EP_REFUSE_NAME" "$SB_AH_NAME" "$SB_AH_PG_NAME" >/dev/null 2>&1 || true
  # SMA-925: the exported root file system of the Bash tool sandbox rows.
  if [ -n "${SB_ROOTFS_DIR:-}" ]; then rm -rf "$SB_ROOTFS_DIR"; fi
  docker volume rm "$EP_KEYS" "$GW_KEYS" >/dev/null 2>&1 || true
  docker network rm "$NET" >/dev/null 2>&1 || true
}

# Poll until the container's own HEALTHCHECK reports healthy. This is the ONLY assertion that
# exercises the probe binary INSIDE the shell-less image — an outside-the-container curl passes
# even when HEALTHCHECK is broken.
wait_healthy() {
  local name="$1" i status
  for i in $(seq 1 60); do
    status="$(docker inspect --format '{{.State.Health.Status}}' "$name" 2>/dev/null || echo missing)"
    [ "$status" = "healthy" ] && { echo "  $name is healthy (in-image probe, ${i}s)"; return 0; }
    [ "$status" = "missing" ] && { echo "::error::$name is gone; logs follow" >&2; docker logs "$name" 2>&1 | tail -30 >&2; return 1; }
    sleep 1
  done
  echo "::error::$name never became healthy (last status: $status)" >&2
  docker logs "$name" 2>&1 | tail -30 >&2
  return 1
}

expect_status() {
  local label="$1" url="$2" want="$3" got
  got="$(docker run --rm --network "$NET" "$CURL_8_11_1_DIGEST" -s -o /dev/null -w '%{http_code}' "$url" || echo 000)"
  if [ "$got" != "$want" ]; then
    echo "::error::${label}: expected HTTP ${want}, got ${got}" >&2
    return 1
  fi
  echo "  ${label}: HTTP ${got}"
}

# Bounds a single Docker CLI invocation to at most `$1` seconds, so a hung `docker inspect`/
# `docker run`/`docker logs` (daemon wedged, control-plane stall) cannot itself carry `wait_ready`
# past its own advertised deadline the way an unbounded call would.
#
# GNU `timeout` would do this in one word and IS present on the `ubuntu-latest` runner this
# script's CI caller uses — but this script is not CI-only: `ci/images/run.sh all` run locally is
# the ONLY pre-merge exercise of this file (`images.yml` is not a required check), and macOS ships
# no `timeout` binary at all (a documented constraint in this repo's CLAUDE.md). Reaching for it
# here would pass on CI and break every local run silently until someone tried one on a Mac. Do
# NOT "simplify" this back to `timeout "$@"` for that reason.
#
# Implemented as background job + a watchdog that escalates TERM then KILL, which needs nothing
# beyond POSIX job control (`&`, `wait`, `kill`) and behaves identically under bash on macOS and
# Linux.
with_deadline() {
  local secs="$1"
  shift
  [ "$secs" -lt 1 ] && secs=1
  "$@" &
  local cmd_pid=$!
  (
    sleep "$secs"
    kill -TERM "$cmd_pid" 2>/dev/null
    sleep 1
    kill -KILL "$cmd_pid" 2>/dev/null
  ) &
  local watchdog_pid=$!
  local rc=0
  wait "$cmd_pid" 2>/dev/null || rc=$?
  # The watchdog either already fired (harmless double-kill of a dead pid) or is still sleeping —
  # either way it must be reaped so it cannot fire a stray kill at a LATER, unrelated pid that the
  # OS has since recycled onto `$cmd_pid`'s old number.
  kill "$watchdog_pid" 2>/dev/null || true
  wait "$watchdog_pid" 2>/dev/null || true
  return "$rc"
}

# Caps `$1` at `$2`, floored at 1 — the shared shape every per-call Docker timeout below uses so
# no single invocation is ever handed more of the budget than `wait_ready` has left.
cap_timeout() {
  local v="$1" ceiling="$2"
  [ "$v" -gt "$ceiling" ] && v="$ceiling"
  [ "$v" -lt 1 ] && v=1
  echo "$v"
}

# SMA-571: `healthy` no longer implies migrated — IAM binds before it migrates, so /healthz
# answers 200 while /readyz is still 503 "migrating". Without this the very next assertion races
# a fresh database's full migration set. Its own budget, deliberately separate from wait_healthy's.
#
# Mirrors wait_healthy's "container is gone" early-out (SMA-571 final review): the most likely
# NEW way this loop fails is a migration failure AFTER `healthy` — the boot-phase drain now runs
# and the container exits 1 — and without this check that burns the full budget (each iteration
# spawning a `docker run`) before ever reporting anything more useful than "last /readyz status:
# 000".
#
# Driven off an ABSOLUTE deadline (CodeRabbit, PR 167), not an iteration count: the old
# `seq 1 120` + `sleep 1` shape claimed a "never became ready" 120s budget in its error message,
# but each iteration also spends up to `--max-time 5` on the request itself — so a run where every
# request times out takes up to 120 * (5 + 1) =~ 12 minutes wall-clock, six times what the message
# says. `$SECONDS` (reset at function entry) tracks elapsed wall-clock directly; each request's
# `--max-time` and the trailing `sleep` are both capped at whatever of the budget remains, so
# neither can itself carry the loop past the deadline it is supposed to enforce.
#
# CodeRabbit round 2 (PR 167): that deadline bounded the LOOP but not the individual Docker calls
# inside it — `docker inspect`, the `docker run` issuing the request, and the diagnostic
# `docker logs` were all unbounded, so any ONE hung Docker call could overshoot the advertised
# budget on its own regardless of how carefully the loop re-checked `remaining` around it. Every
# Docker invocation below is now re-checked against the CURRENT `remaining` immediately before it
# runs (so a call that cannot fit in what is left is skipped rather than started) and wrapped in
# `with_deadline` so a call that DOES start cannot itself outlive the budget.
wait_ready() {
  local name="$1" url="$2" budget="${3:-120}" code=000 status start elapsed remaining req_timeout sleep_for insp_timeout run_timeout
  start=$SECONDS
  while :; do
    elapsed=$((SECONDS - start))
    remaining=$((budget - elapsed))
    [ "$remaining" -le 0 ] && break
    # Diagnostic control-plane call — normally instant, so capped at a small fixed ceiling
    # (never more than 5s of the budget) rather than however much of `remaining` happens to be
    # left, so a wedged daemon still yields several retries instead of burning the whole budget
    # on one inspect.
    insp_timeout="$(cap_timeout "$remaining" 5)"
    status="$(with_deadline "$insp_timeout" docker inspect --format '{{.State.Status}}' "$name" 2>/dev/null || echo missing)"
    if [ "$status" != "running" ]; then
      echo "::error::$name is gone (status: $status); logs follow" >&2
      remaining=$((budget - (SECONDS - start)))
      with_deadline "$(cap_timeout "$remaining" 10)" docker logs "$name" 2>&1 | tail -30 >&2
      return 1
    fi
    remaining=$((budget - (SECONDS - start)))
    [ "$remaining" -le 0 ] && break
    # `--connect-timeout`/`--max-time`: this is a POLLING loop, so a single hung request would
    # otherwise stall past the deadline rather than just costing one iteration. Capped at whatever
    # of the budget remains (and never below 1s), not a fixed 5s.
    req_timeout=$((remaining < 5 ? remaining : 5))
    [ "$req_timeout" -lt 1 ] && req_timeout=1
    # `docker run`'s OWN startup (image already pulled, but the daemon still has to create and
    # start a container) is outside curl's `--max-time`, so the `docker run` invocation itself is
    # bounded too — a few seconds' allowance over `req_timeout` for that overhead, still capped at
    # whatever of the budget remains.
    run_timeout="$(cap_timeout $((req_timeout + 3)) "$remaining")"
    code="$(with_deadline "$run_timeout" docker run --rm --network "$NET" "$CURL_8_11_1_DIGEST" -s --connect-timeout 2 --max-time "$req_timeout" -o /dev/null -w '%{http_code}' "$url" || echo 000)"
    [ "$code" = "200" ] && { echo "  $name is ready (${elapsed}s)"; return 0; }
    remaining=$((budget - (SECONDS - start)))
    [ "$remaining" -le 0 ] && break
    sleep_for=$((remaining < 1 ? remaining : 1))
    sleep "$sleep_for"
  done
  echo "::error::$name never became ready within ${budget}s (last /readyz status: $code)" >&2
  with_deadline 10 docker logs "$name" 2>&1 | tail -30 >&2
  return 1
}

# The base must stay the base. Without these a future `FROM ubuntu:24.04` "just to debug
# something" would pass every other assertion in this suite.
assert_base_intact() {
  local image="$1" certs size
  if docker run --rm --entrypoint /bin/sh "$image" -c true >/dev/null 2>&1; then
    echo "::error::${image} has a shell; the runtime base must stay chiseled/scratch." >&2
    return 1
  fi
  docker create --name "$CERTPROBE_NAME" "$image" >/dev/null
  certs="$(docker cp "$CERTPROBE_NAME":/etc/ssl/certs/ca-certificates.crt - 2>/dev/null | tar -xO 2>/dev/null | grep -c 'BEGIN CERTIFICATE' || true)"
  docker rm -f "$CERTPROBE_NAME" >/dev/null
  if [ "${certs:-0}" -lt 100 ]; then
    echo "::error::${image} carries ${certs} CA certificates; the trust bundle is missing or truncated." >&2
    return 1
  fi
  size="$(docker image inspect --format '{{.Size}}' "$image")"
  if [ "$size" -gt 209715200 ]; then
    echo "::error::${image} is ${size} bytes, over the 200 MB ceiling — the runtime base has probably grown." >&2
    return 1
  fi
  echo "  ${image}: no shell, ${certs} CA certs, $((size / 1024 / 1024)) MB"
}

# The image under test must be the one THIS checkout built. This replaces the old rule that
# `smoke` took no service argument (SMA-500): the danger was that `smoke` would test a stale or
# absent image of the OTHER service and still report SMOKE OK. A per-service smoke never touches
# the other service's image, and this check refuses a stale image of the service it does test.
assert_fresh() {
  local image="$1" rev
  rev="$(docker image inspect --format '{{index .Config.Labels "org.opencontainers.image.revision"}}' "$image" 2>/dev/null || true)"
  if [ "$rev" != "$REVISION" ]; then
    echo "::error::${image} carries revision '${rev:-<none>}', expected ${REVISION}: a stale or absent image would be smoke-tested." >&2
    return 1
  fi
}

smoke_gateway() {
  echo "== gateway: standalone =="
  # Runtime-only config (AC-2): env vars ONLY, no config file, no --env-file. Success IS the
  # proof. SMA-986: the gateway has no operator key any more. At boot it needs two FILES: a model
  # credential private key (`model_credentials.private_key_files`) and the IAM service credential
  # (`iam.service_credential_file`). Both live in a named volume that this run fills, as the
  # egress-proxy smoke does for its key: a throwaway X25519 private key (any 32 random bytes are
  # one, RFC 7748) and a literal dummy credential. Neither is ever a real secret, and the volume
  # is removed in cleanup(). The gateway reads the credential file only on an IAM fetch, and no
  # IAM is reachable here, so no model route loads: this smoke proves the boot and the probes only.
  docker volume create "$GW_KEYS" >/dev/null
  # Runs as root only to write and chown the files for the runtime uid 65532.
  docker run --rm --user 0 -v "${GW_KEYS}:/keys" "$POSTGRES_16_ALPINE_DIGEST" sh -c \
    'head -c 32 /dev/urandom > /keys/model-key-1 && printf smoke-not-a-real-credential > /keys/iam-service-credential && chown 65532:65532 /keys/model-key-1 /keys/iam-service-credential && chmod 0400 /keys/model-key-1 /keys/iam-service-credential'
  docker run -d --name "$GW_NAME" --network "$NET" \
    -v "${GW_KEYS}:/run/secrets/paigasus:ro" \
    -e GATEWAY_IAM__SERVICE_CREDENTIAL_FILE=/run/secrets/paigasus/iam-service-credential \
    -e GATEWAY_MODEL_CREDENTIALS__PRIVATE_KEY_FILES='["/run/secrets/paigasus/model-key-1"]' \
    paigasus-gateway:dev >/dev/null
  wait_healthy "$GW_NAME"
  expect_status "gateway /healthz" "http://${GW_NAME}:8088/healthz" 200
  # The NEGATIVE case is the point: no IAM is reachable, so a /readyz returning 200 is lying.
  expect_status "gateway /readyz (no IAM)" "http://${GW_NAME}:8088/readyz" 503
  # Capture the ACTUAL exit code rather than treating any non-zero as proof: the healthcheck
  # subcommand's contract is 0=healthy, 1=unhealthy, 2=usage error (§ D4 in the design doc). If
  # `--path` were ever renamed, the binary would exit 2 (usage error) and a bare `if !` would
  # read that as "correctly reported unready" — the only assertion proving `--path` works would
  # have silently stopped proving it. Require exactly 1.
  local readyz_rc=0
  docker exec "$GW_NAME" /usr/local/bin/paigasus-service healthcheck --path /readyz || readyz_rc=$?
  case "$readyz_rc" in
    1) echo "  gateway readyz probe exits 1 (unhealthy) while unready (in-image, --path works)" ;;
    0) echo "::error::gateway readyz probe reported healthy (exit 0) with no IAM reachable" >&2; return 1 ;;
    2) echo "::error::gateway readyz probe exited 2 (usage error) — --path was rejected, so this no longer proves --path works" >&2; return 1 ;;
    *) echo "::error::gateway readyz probe exited ${readyz_rc}, expected exactly 1 (unhealthy)" >&2; return 1 ;;
  esac
  assert_base_intact paigasus-gateway:dev
}

smoke_iam() {
  echo "== iam: with postgres, reached BY HOSTNAME =="
  # --health-cmd/--health-interval + wait_healthy, not a fixed `sleep`: sea-orm's
  # Database::connect does not retry, so IAM's own boot attempt must land AFTER postgres is
  # actually accepting connections, not after a guessed wait. A fixed `sleep 8` either wastes
  # time on a fast runner or, worse, is too short on a slow one — IAM would exit before postgres
  # is ready, and wait_healthy on IAM would then burn its own 60s budget reporting a probe
  # failure that was really "postgres wasn't up yet".
  docker run -d --name "$PG_NAME" --network "$NET" \
    --health-cmd 'pg_isready -h 127.0.0.1 -U postgres' --health-interval=1s \
    -e POSTGRES_PASSWORD=smoke -e POSTGRES_DB=iam "$POSTGRES_16_ALPINE_DIGEST" >/dev/null
  wait_healthy "$PG_NAME"
  # `$PG_NAME`, never 127.0.0.1: this is what exercises glibc name resolution inside the
  # chiseled rootfs. An IP literal would bypass NSS entirely and the assertion would go vacuous.
  # IAM_API_KEYS__PEPPER: IamConfig::validate requires a base64 pepper decoding to >=32 bytes
  # (ApiKeyConfig::pepper / Pepper::from_config) — boot fails without it. A literal dummy, never
  # a real secret; decodes to 43 bytes.
  docker run -d --name "$IAM_NAME" --network "$NET" \
    -e IAM_DATABASE_URL="postgres://postgres:smoke@${PG_NAME}:5432/iam" \
    -e IAM_AUTHN__ISSUERS='[{issuer="https://idp.example.com",audiences=["paigasus"]}]' \
    -e IAM_API_KEYS__PEPPER="cGFpZ2FzdXMtc21va2UtcGVwcGVyLW5vdC1hLXJlYWwtc2VjcmV0LTAwMA==" \
    paigasus-iam:dev >/dev/null
  wait_healthy "$IAM_NAME"
  wait_ready "$IAM_NAME" "http://${IAM_NAME}:8080/readyz"
  expect_status "iam /healthz" "http://${IAM_NAME}:8080/healthz" 200
  expect_status "iam /readyz"  "http://${IAM_NAME}:8080/readyz"  200
  assert_base_intact paigasus-iam:dev
}

# SMA-786 spec 6.10: the agent host has its own Postgres container, so this smoke does not share
# state with smoke_iam. The database host is a container NAME, never an IP, so glibc name
# resolution in the chiseled rootfs is exercised. The password is a literal dummy.
smoke_agent_host() {
  echo "== agent-host: with postgres, reached BY HOSTNAME =="
  docker run -d --name "$AH_PG_NAME" --network "$NET" \
    --health-cmd 'pg_isready -h 127.0.0.1 -U postgres' --health-interval=1s \
    -e POSTGRES_PASSWORD=smoke -e POSTGRES_DB=agent_host "$POSTGRES_16_ALPINE_DIGEST" >/dev/null
  wait_healthy "$AH_PG_NAME"
  # SMA-793: the worker needs [permissions], and [permissions] needs IAM, the gateway and NATS.
  # This smoke has only Postgres, so it runs with the worker off. The scheduler and the probes
  # that it checks do not need the worker.
  docker run -d --name "$AH_NAME" --network "$NET" \
    -e AGENT_HOST_DATABASE_URL="postgres://postgres:smoke@${AH_PG_NAME}:5432/agent_host" \
    -e AGENT_HOST_WORKER__ENABLED=false \
    paigasus-agent-host:dev >/dev/null
  wait_healthy "$AH_NAME"
  wait_ready "$AH_NAME" "http://${AH_NAME}:8086/readyz"
  expect_status "agent-host /healthz" "http://${AH_NAME}:8086/healthz" 200
  expect_status "agent-host /readyz"  "http://${AH_NAME}:8086/readyz"  200
  # SMA-788 spec 5.1, the second control: the scheduler resolves `Europe/Berlin` in this image.
  # The runtime rootfs has no /usr/share/zoneinfo, so a schedule row in that zone fires only when
  # the bundled time zone data works. The row is due one minute ago. The default scheduler loop
  # runs without any setting. A miss is an error, and `fire_attempts` must stay 0.
  local ah_psql=(docker exec "$AH_PG_NAME" psql -U postgres -d agent_host -v ON_ERROR_STOP=1 -tA)
  # Run one bounded query; the output goes through a file, never a `$( )` capture of with_deadline.
  ah_query() {
    local q_out q_rc=0
    q_out="$(mktemp "${TMPDIR:-/tmp}/paigasus-ah-q.XXXXXX")" || return 1
    with_deadline 10 "${ah_psql[@]}" -c "$1" >"$q_out" 2>/dev/null || q_rc=$?
    cat "$q_out"
    rm -f "$q_out"
    return "$q_rc"
  }
  "${ah_psql[@]}" -c "
    WITH a AS (
      INSERT INTO agent (id, org_id, name, model, instructions)
      VALUES (gen_random_uuid(), gen_random_uuid(), 'smoke', 'scripted', 'smoke')
      RETURNING id, org_id),
    i AS (
      INSERT INTO inbox (id, org_id, agent_id, principal_id)
      SELECT gen_random_uuid(), a.org_id, a.id, gen_random_uuid() FROM a
      RETURNING id)
    INSERT INTO timer (id, inbox_id, kind, origin, status, note, cron, tz, next_slot, next_slot_second, scheduled_at, next_fire_at)
    SELECT gen_random_uuid(), i.id, 'schedule', 'agent', 'active', '', '0 9 * * *', 'Europe/Berlin',
           '2026-01-01 09:00'::timestamp, false, now() - interval '1 minute', now() - interval '1 minute'
    FROM i" >/dev/null
  # Every psql call below runs under `with_deadline`, so a stalled psql cannot outlive the 30 s
  # budget. The budget is absolute: `$SECONDS` tracks the elapsed time.
  local ah_fired=0 ah_start=$SECONDS ah_remaining ah_out ah_tmp
  while :; do
    ah_remaining=$((30 - (SECONDS - ah_start)))
    [ "$ah_remaining" -le 0 ] && break
    # Capture into a file, not `$( )`: the with_deadline watchdog holds a capture pipe open (SMA-670 M7).
    ah_tmp="$(mktemp "${TMPDIR:-/tmp}/paigasus-ah-q.XXXXXX")"
    with_deadline "$(cap_timeout "$ah_remaining" 5)" "${ah_psql[@]}" -c "SELECT count(*) FROM inbox_event WHERE source = 'urn:paigasus:agents:timer:agent'" >"$ah_tmp" 2>/dev/null || echo 0 >"$ah_tmp"
    ah_out="$(cat "$ah_tmp")"
    rm -f "$ah_tmp"
    case "$ah_out" in '' | *[!0-9]*) ah_out=0 ;; esac
    ah_fired="$ah_out"
    [ "$ah_fired" -ge 1 ] && break
    ah_remaining=$((30 - (SECONDS - ah_start)))
    [ "$ah_remaining" -le 0 ] && break
    sleep 1
  done
  if [ "$ah_fired" -lt 1 ]; then
    echo "::error::agent-host fired no timer event for a due Europe/Berlin schedule within 30 s" >&2
    with_deadline 10 docker logs "$AH_NAME" 2>&1 | tail -n 20 >&2
    return 1
  fi
  # The schedule must fire once, not once for each pass. The default poll interval is 5 s, so wait
  # 6 s, then count. The next slot is 09:00 Europe/Berlin: a run within 2 minutes before it could
  # fire the schedule a second time for a good reason, so the exact count is skipped then.
  sleep 6
  local ah_berlin_hm
  ah_berlin_hm="$(TZ=Europe/Berlin date +%H%M)"
  if [ "$ah_berlin_hm" -ge 0858 ] && [ "$ah_berlin_hm" -le 0901 ]; then
    echo "  agent-host exact fire count skipped: the time in Berlin is ${ah_berlin_hm}, close to the 09:00 slot"
  else
    local ah_events ah_count
    ah_events="$(ah_query "SELECT count(*) FROM inbox_event WHERE source = 'urn:paigasus:agents:timer:agent'")"
    ah_count="$(ah_query "SELECT max(fire_count) FROM timer")"
    [ "$ah_events" = "1" ] || { echo "::error::agent-host made ${ah_events} timer events, expected exactly 1" >&2; return 1; }
    [ "$ah_count" = "1" ] || { echo "::error::agent-host timer row has fire_count=${ah_count}, expected 1" >&2; return 1; }
  fi
  local ah_attempts
  ah_attempts="$(ah_query "SELECT max(fire_attempts) FROM timer")"
  [ "$ah_attempts" = "0" ] || { echo "::error::agent-host timer row has fire_attempts=${ah_attempts}, expected 0" >&2; return 1; }
  echo "  agent-host fired a due Europe/Berlin schedule (bundled time zone data works in the image)"
  # The NEGATIVE row: stop Postgres. /readyz must report 503, and the in-image healthcheck must
  # exit exactly 1 (0 = healthy, 1 = unhealthy, 2 = usage error). Exit 2 would mean --path was
  # rejected, so a bare non-zero check would stop proving that --path works.
  docker stop "$AH_PG_NAME" >/dev/null
  expect_status "agent-host /readyz (postgres stopped)" "http://${AH_NAME}:8086/readyz" 503
  local readyz_rc=0
  docker exec "$AH_NAME" /usr/local/bin/paigasus-service healthcheck --path /readyz || readyz_rc=$?
  case "$readyz_rc" in
    1) echo "  agent-host readyz probe exits 1 (unhealthy) while postgres is down (in-image, --path works)" ;;
    0) echo "::error::agent-host readyz probe reported healthy (exit 0) with postgres stopped" >&2; return 1 ;;
    2) echo "::error::agent-host readyz probe exited 2 (usage error) — --path was rejected" >&2; return 1 ;;
    *) echo "::error::agent-host readyz probe exited ${readyz_rc}, expected exactly 1 (unhealthy)" >&2; return 1 ;;
  esac
  assert_base_intact paigasus-agent-host:dev
}

# SMA-921: the egress-proxy sidecar. Three rows, in this order.
# (3) An EMPTY database: /readyz is 503 and the in-image healthcheck exits exactly 1.
# (1) The agent-host image applies its migrations to the same database: /readyz turns 200 and the
#     healthcheck exits 0. This also proves that the `healthcheck` mode is wired in main.rs.
#     smoke() then checks that the process runs as uid 65533.
# (2) The same image with `--user 65532` (the worker uid) exits non-zero and logs the refusal.
# The 32-byte key is a file in a named volume. It is owned by uid 65533 with mode 0400. A bind
# mount of a host file would hide an ownership defect on macOS (Docker Desktop shows every file as
# the container user) and show it on a Linux runner. A volume keeps the ownership the same on both.
# `/run/egress-control` and `/run/egress-runs` are tmpfs mounts owned by 65533: the image has no
# writable directory of its own.
smoke_egress_proxy() {
  echo "== egress-proxy: empty database, then the agent-host migration, then the uid refusal =="
  docker run -d --name "$EP_PG_NAME" --network "$NET" \
    --health-cmd 'pg_isready -h 127.0.0.1 -U postgres' --health-interval=1s \
    -e POSTGRES_PASSWORD=smoke -e POSTGRES_DB=agent_host "$POSTGRES_16_ALPINE_DIGEST" >/dev/null
  wait_healthy "$EP_PG_NAME"
  local ep_key_id
  docker volume create "$EP_KEYS" >/dev/null
  # Runs as root only to write and chown the key. The key id is the first 8 bytes of the SHA-256
  # of the key, in hex (16 characters).
  ep_key_id="$(docker run --rm --user 0 -v "${EP_KEYS}:/keys" "$POSTGRES_16_ALPINE_DIGEST" sh -c \
    'head -c 32 /dev/urandom > /keys/kek-1 && chown 65533:65533 /keys/kek-1 && chmod 0400 /keys/kek-1 && sha256sum < /keys/kek-1 | cut -c1-16')"
  case "$ep_key_id" in
    [0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]) ;;
    *) echo "::error::egress-proxy smoke could not compute the key id (got '${ep_key_id}')" >&2; return 1 ;;
  esac
  local ep_run=(
    --network "$NET"
    --tmpfs /run/egress-control:uid=65533,gid=65533,mode=0750
    --tmpfs /run/egress-runs:uid=65533,gid=65533,mode=0750
    -v "${EP_KEYS}:/keys:ro"
    -e HOSTNAME=smoke-egress-proxy
    -e "EGRESS_PROXY_DATABASE_URL=postgres://postgres:smoke@${EP_PG_NAME}:5432/agent_host"
    -e 'EGRESS_PROXY_VAULT__KEY_FILES=["/keys/kek-1"]'
    -e "EGRESS_PROXY_VAULT__PRIMARY_KEY_ID=${ep_key_id}"
    -e EGRESS_PROXY_CONTROL_SOCKET=/run/egress-control/control.sock
    -e EGRESS_PROXY_RUNS_DIR=/run/egress-runs
  )
  docker run -d --name "$EP_NAME" "${ep_run[@]}" paigasus-egress-proxy:dev >/dev/null
  wait_healthy "$EP_NAME"
  # Row 3: nothing has migrated the database yet.
  expect_status "egress-proxy /healthz" "http://${EP_NAME}:8087/healthz" 200
  expect_status "egress-proxy /readyz (empty database)" "http://${EP_NAME}:8087/readyz" 503
  ep_healthcheck_expect 1 "no migration"
  # Row 1: the agent-host image migrates the database. The worker is off, as in smoke_agent_host.
  docker run -d --name "$EP_MIG_NAME" --network "$NET" \
    -e AGENT_HOST_DATABASE_URL="postgres://postgres:smoke@${EP_PG_NAME}:5432/agent_host" \
    -e AGENT_HOST_WORKER__ENABLED=false \
    paigasus-agent-host:dev >/dev/null
  wait_ready "$EP_MIG_NAME" "http://${EP_MIG_NAME}:8086/readyz"
  wait_ready "$EP_NAME" "http://${EP_NAME}:8087/readyz"
  expect_status "egress-proxy /readyz (migrated)" "http://${EP_NAME}:8087/readyz" 200
  ep_healthcheck_expect 0 "migrated"
  # Row 2: the worker uid is refused. The container must exit by itself and log the refusal.
  docker run -d --name "$EP_REFUSE_NAME" --user 65532 "${ep_run[@]}" paigasus-egress-proxy:dev >/dev/null
  local ep_wait_out ep_code
  ep_wait_out="$(mktemp "${TMPDIR:-/tmp}/paigasus-ep-wait.XXXXXX")"
  with_deadline 30 docker wait "$EP_REFUSE_NAME" >"$ep_wait_out" 2>/dev/null || true
  ep_code="$(cat "$ep_wait_out")"
  rm -f "$ep_wait_out"
  case "$ep_code" in '' | *[!0-9]*) echo "::error::egress-proxy as uid 65532 did not exit within 30 s" >&2; return 1 ;; esac
  if [ "$ep_code" -eq 0 ]; then
    echo "::error::egress-proxy as uid 65532 exited 0; it must refuse the worker uid" >&2
    return 1
  fi
  # The log goes to a file, then grep reads the file: a pipe into `grep -q` can SIGPIPE the producer.
  local ep_log
  ep_log="$(mktemp "${TMPDIR:-/tmp}/paigasus-ep-log.XXXXXX")"
  docker logs "$EP_REFUSE_NAME" >"$ep_log" 2>&1 || true
  if ! grep -F -q "the sidecar must not run as the worker uid" "$ep_log"; then
    echo "::error::egress-proxy as uid 65532 exited ${ep_code} but its log holds no uid refusal; logs follow" >&2
    tail -n 20 "$ep_log" >&2
    rm -f "$ep_log"
    return 1
  fi
  rm -f "$ep_log"
  echo "  egress-proxy refuses the worker uid 65532 (exit ${ep_code}, refusal logged)"
  assert_base_intact paigasus-egress-proxy:dev
}

# --- SMA-925: the agent-sandbox root file system and the Bash tool sandbox rows ---------------------
# images/agent-sandbox/Dockerfile makes the root file system of the Bash tool sandbox. The agent host
# reads it from `[sandbox] rootfs_dir`. It is not a service image: it has no release chain and no SBOM.
SB_IMAGE_REPO="paigasus-agent-sandbox"
SB_AH_NAME="smoke-ah-sandbox-${RUN_ID}"
SB_AH_PG_NAME="smoke-ah-sb-pg-${RUN_ID}"
SB_ROOTFS_DIR=""

# build_sandbox_rootfs [--target test] — builds paigasus-agent-sandbox:dev, or :test with the
# hostile helper. It has the retry loop of build_rs_with_retry, but the image has no `rootfs` stage,
# so every failed attempt is retried (the apt fetch from snapshot.debian.org is the network call).
build_sandbox_rootfs() {
  local tag="dev" target_args=() attempt=1 rc pause
  if [ "${1:-}" = "--target" ]; then
    [ "${2:-}" = "test" ] || { echo "usage: ci/images/run.sh build-sandbox-rootfs [--target test]" >&2; return 1; }
    tag="test"
    target_args=(--target test)
  elif [ -n "${1:-}" ]; then
    echo "usage: ci/images/run.sh build-sandbox-rootfs [--target test]" >&2
    return 1
  fi
  echo "== build ${SB_IMAGE_REPO}:${tag} =="
  while :; do
    # The capture form keeps the docker status under `set -e`, as in build_rs_with_retry.
    rc=0
    docker buildx build --load --progress=plain \
      --build-context "helper=${ROOT}/ci/sandbox-e2e" \
      -f "${ROOT}/images/agent-sandbox/Dockerfile" \
      ${target_args[@]+"${target_args[@]}"} \
      --label "org.opencontainers.image.revision=${REVISION}" \
      -t "${SB_IMAGE_REPO}:${tag}" \
      "${ROOT}/images/agent-sandbox" || rc=$?
    [ "$rc" -eq 0 ] && return 0
    if [ "$attempt" -lt "$RS_BUILD_ATTEMPTS" ]; then
      pause="${RS_BUILD_PAUSES[attempt-1]}"
      echo "::warning::agent-sandbox image build attempt ${attempt} of ${RS_BUILD_ATTEMPTS} failed; retrying in ${pause} s" >&2
      sleep "$pause"
      attempt=$((attempt + 1))
      continue
    fi
    return "$rc"
  done
}

# export_sandbox_rootfs <tag> <dir> — writes the root file system of an image into <dir>, and checks
# the mount points and the bind destinations that Helikon needs. The `dev/` entries that docker
# adds (`dev/console` and others) are left out: a user that is not root cannot make a device node.
# `dev/?*` keeps the `dev/` directory itself.
export_sandbox_rootfs() {
  local tag="$1" dir="$2" cid d f
  [ -n "$tag" ] && [ -d "$dir" ] || { echo "usage: ci/images/run.sh export-sandbox-rootfs <tag> <dir>" >&2; return 1; }
  cid="$(docker create "$tag" /bin/true)"
  # Under `set -e` and `pipefail` a failed export fails the function. The container goes in all cases.
  local rc=0
  docker export "$cid" | tar -x --no-same-owner --exclude='dev/?*' -C "$dir" || rc=$?
  docker rm "$cid" >/dev/null
  [ "$rc" -eq 0 ] || { echo "::error::could not export ${tag} to ${dir} (rc ${rc})" >&2; return "$rc"; }
  for d in workspace tmp dev proc; do
    if [ ! -d "$dir/$d" ] || [ -L "$dir/$d" ]; then
      echo "::error::the root file system of ${tag} has no real directory /${d}" >&2
      return 1
    fi
  done
  for f in etc/paigasus/ca-bundle.pem etc/ssl/certs/ca-certificates.crt; do
    if [ ! -f "$dir/$f" ] || [ -L "$dir/$f" ]; then
      echo "::error::the root file system of ${tag} has no regular file /${f} (a bind destination)" >&2
      return 1
    fi
  done
  echo "  ${tag}: /workspace /tmp /dev /proc are directories; the two bind destinations are regular files"
}

# smoke_sandbox_rootfs — curl and git run in the image, and the export checks pass.
smoke_sandbox_rootfs() {
  local dir
  echo "== agent-sandbox root file system =="
  docker run --rm "${SB_IMAGE_REPO}:dev" curl --version | sed -n 1p
  docker run --rm "${SB_IMAGE_REPO}:dev" git --version
  dir="$(mktemp -d "${TMPDIR:-/tmp}/paigasus-sb-rootfs.XXXXXX")"
  local rc=0
  export_sandbox_rootfs "${SB_IMAGE_REPO}:dev" "$dir" || rc=$?
  rm -rf "$dir"
  return "$rc"
}

# One text row of the Bash tool sandbox smoke. <row> is the label. It starts the agent-host image
# with the settings of spec 5.12, waits for /readyz, and leaves the container name in SB_AH_NAME.
# The remaining arguments are extra `docker run` options (the seccomp option of row 1).
sandbox_row_start() {
  local row="$1"
  shift
  docker rm -f "$SB_AH_NAME" >/dev/null 2>&1 || true
  # The uid 65532 owns the work root. The root file system is read-only. No capability is added,
  # and the AppArmor profile is off, as the runbook says for the node (section 7).
  docker run -d --name "$SB_AH_NAME" --network "$NET" --user 65532 \
    --security-opt apparmor=unconfined \
    --tmpfs /tmp:rw,mode=1777 \
    --tmpfs /var/lib/agent-sandbox:uid=65532,gid=65532,mode=0700 \
    -v "${SB_ROOTFS_DIR}:/opt/agent-sandbox:ro" \
    -e AGENT_HOST_DATABASE_URL="postgres://postgres:smoke@${SB_AH_PG_NAME}:5432/agent_host" \
    -e AGENT_HOST_WORKER__ENABLED=false \
    -e AGENT_HOST_IAM__GRPC_ADDR=http://127.0.0.1:50051 \
    -e AGENT_HOST_IAM__TLS__MODE=loopback_insecure \
    -e AGENT_HOST_EGRESS__CONTROL_SOCKET=/run/egress/control.sock \
    -e AGENT_HOST_SANDBOX__ROOTFS_DIR=/opt/agent-sandbox \
    -e AGENT_HOST_SANDBOX__WORKSPACE_DIR=/var/lib/agent-sandbox \
    "$@" \
    paigasus-agent-host:dev >/dev/null
  wait_ready "$SB_AH_NAME" "http://${SB_AH_NAME}:8086/readyz"
  echo "  ${row}: agent host is ready"
}

# The last sandbox lines of a log file. The log holds many sqlx lines, so a plain tail shows none of them.
sandbox_log_tail() {
  grep -F -e "sandbox" -e "boot probe" "$1" | tail -n 20 || true
}

# The text of /metrics, in a file (never a `$( )` capture of a watchdog, as in ah_query).
sandbox_metrics() {
  local out="$1"
  with_deadline 15 docker run --rm --network "$NET" "$CURL_8_11_1_DIGEST" -s --max-time 10 "http://${SB_AH_NAME}:8086/metrics" >"$out" 2>/dev/null
}

# smoke_agent_host_sandbox — the two container rows of spec 5.12. They run the boot probe of the
# release agent-host image. Row 3 (the sidecar refuses uid 65532) is smoke_egress_proxy, row 2 of that
# function. These rows are not a required check (spec 4.1).
smoke_agent_host_sandbox() {
  local metrics log
  echo "== agent-host with the Bash tool sandbox: shipped seccomp profile, then Docker default =="
  docker run -d --name "$SB_AH_PG_NAME" --network "$NET" \
    --health-cmd 'pg_isready -h 127.0.0.1 -U postgres' --health-interval=1s \
    -e POSTGRES_PASSWORD=smoke -e POSTGRES_DB=agent_host "$POSTGRES_16_ALPINE_DIGEST" >/dev/null
  wait_healthy "$SB_AH_PG_NAME"
  SB_ROOTFS_DIR="$(mktemp -d "${TMPDIR:-/tmp}/paigasus-sb-rootfs.XXXXXX")"
  chmod 0755 "$SB_ROOTFS_DIR"
  export_sandbox_rootfs "${SB_IMAGE_REPO}:dev" "$SB_ROOTFS_DIR"
  metrics="$(mktemp "${TMPDIR:-/tmp}/paigasus-sb-metrics.XXXXXX")"
  log="$(mktemp "${TMPDIR:-/tmp}/paigasus-sb-log.XXXXXX")"

  # Row 1: the shipped profile. The probe passes. The container keeps the default masked /proc, so
  # the info line says that /proc is not available.
  sandbox_row_start "row 1 (shipped profile)" --security-opt "seccomp=${ROOT}/ops/seccomp/agent-host-sandbox.json"
  sandbox_metrics "$metrics" || true
  docker logs "$SB_AH_NAME" >"$log" 2>&1 || true
  if ! grep -E -q '^agent_host_sandbox_available(\{[^}]*\})? 1$' "$metrics"; then
    echo "::error::row 1: /metrics has no 'agent_host_sandbox_available 1'; the log follows" >&2
    grep '^agent_host_sandbox_available' "$metrics" >&2 || true
    sandbox_log_tail "$log" >&2
    rm -f "$metrics" "$log"
    return 1
  fi
  # The log is JSON. The field is `"proc_available":"Some(false)"`: the probe logs the Option with `?`.
  if ! grep -E -q 'passed the boot probe.*"proc_available":"Some\(false\)"' "$log"; then
    echo "::error::row 1: the log has no probe 'info' line with proc_available=false; the log follows" >&2
    sandbox_log_tail "$log" >&2
    rm -f "$metrics" "$log"
    return 1
  fi
  echo "  row 1: the gauge is 1 and the probe line has proc_available=false"
  docker rm -f "$SB_AH_NAME" >/dev/null

  # Row 2: the Docker default seccomp profile refuses the namespace calls. The gauge is 0. The
  # `error` line names a step of the sandbox and the runbook section.
  sandbox_row_start "row 2 (Docker default seccomp)"
  sandbox_metrics "$metrics" || true
  docker logs "$SB_AH_NAME" >"$log" 2>&1 || true
  if ! grep -E -q '^agent_host_sandbox_available(\{[^}]*\})? 0$' "$metrics"; then
    echo "::error::row 2: /metrics has no 'agent_host_sandbox_available 0'; the log follows" >&2
    grep '^agent_host_sandbox_available' "$metrics" >&2 || true
    sandbox_log_tail "$log" >&2
    rm -f "$metrics" "$log"
    return 1
  fi
  # One line holds the message, the step and the runbook link, in this order.
  if ! grep -E -q 'failed the boot probe.*"step":"(user_namespace|id_map|hostname|mount_propagation)".*#7-the-bash-tool-sandbox' "$log"; then
    echo "::error::row 2: the log has no probe 'error' line with a step and the runbook link; the log follows" >&2
    sandbox_log_tail "$log" >&2
    rm -f "$metrics" "$log"
    return 1
  fi
  echo "  row 2: the gauge is 0 and the error line names a step and the runbook section"
  rm -f "$metrics" "$log"
  docker rm -f "$SB_AH_NAME" "$SB_AH_PG_NAME" >/dev/null
  assert_base_intact paigasus-agent-host:dev
}

# The in-image `healthcheck --path /readyz` must exit exactly $1 (0 healthy, 1 unhealthy). Exit 2
# is a usage error: `--path` was rejected, so a bare non-zero check would stop proving that
# `--path` works.
ep_healthcheck_expect() {
  local want="$1" label="$2" rc=0
  docker exec "$EP_NAME" /usr/local/bin/paigasus-service healthcheck --path /readyz || rc=$?
  if [ "$rc" != "$want" ]; then
    echo "::error::egress-proxy readyz probe (${label}) exited ${rc}, expected exactly ${want} (2 means --path was rejected)" >&2
    return 1
  fi
  echo "  egress-proxy readyz probe exits ${want} (${label}, in-image, --path works)"
}

# `docker top`, not `docker inspect .Config.User`: the latter reads IMAGE config, so a
# `--user 0` invocation would still pass it.
# `-o pid,uid`, not `-o pid,user` or `-o user` alone: `pid` stays required — some docker
# engines (observed on Docker Desktop 29.6.2) need it present in the ps format to correlate
# host processes back to the container and error `Couldn't find PID field in ps output`
# otherwise — but `user` is resolved through NSS, so on a Linux runner where uid 65532
# resolves to a synthesized name (e.g. nss-systemd on GitHub-hosted ubuntu-latest) this would
# print a username instead of "65532" and false-negative CI on a correct image. `uid` is the
# raw numeric column and is never name-resolved. Do NOT "simplify" this back to `-o user`.
# `awk '{print $NF}'` takes the last column so the field order doesn't matter.
assert_uid() {
  local c="$1" want="$2" uid
  uid="$(docker top "$c" -o pid,uid 2>/dev/null | tail -1 | awk '{print $NF}')"
  [ "$uid" = "$want" ] || { echo "::error::$c runs as ${uid}, expected ${want}" >&2; return 1; }
  echo "  $c runs as uid ${uid}"
}

smoke() {
  local s
  trap cleanup EXIT
  cleanup
  docker network create "$NET" >/dev/null
  for s in "$@"; do
    case "$s" in
      gateway) assert_fresh paigasus-gateway:dev; smoke_gateway; assert_uid "$GW_NAME" 65532 ;;
      iam)     assert_fresh paigasus-iam:dev;     smoke_iam;     assert_uid "$IAM_NAME" 65532 ;;
      agent-host) assert_fresh paigasus-agent-host:dev; smoke_agent_host; assert_uid "$AH_NAME" 65532 ;;
      # SMA-921: the sidecar image, and the agent-host image that migrates its database.
      egress-proxy) assert_fresh paigasus-egress-proxy:dev; assert_fresh paigasus-agent-host:dev; smoke_egress_proxy; assert_uid "$EP_NAME" 65533 ;;
      # SMA-925: the two Bash tool sandbox rows. The rows need the root file system image and the
      # agent-host image. Row 3 of spec 5.12 is the egress-proxy smoke above.
      agent-host-sandbox) assert_fresh paigasus-agent-host:dev; assert_fresh "${SB_IMAGE_REPO}:dev"; smoke_agent_host_sandbox ;;
      *) echo "unknown service: $s" >&2; return 1 ;;
    esac
  done
  echo "SMOKE OK ($*)"
}

# --- console smoke (SMA-513 spec § 5.4 and § 5.5) ------------------------------------------------
# A text allowlist over ts/Dockerfile's COPY instructions cannot see a missing .next/static: Next's
# standalone output carries none of its own (measured, SMA-510) and the staging copy in the builder
# stage is what supplies it. An image built without that copy still answers 200 on
# <basePath>/healthz, so a probe-based smoke passes while every client chunk 404s. These assertions
# fetch the SERVED CHUNK instead, which is the only form that fails on the real defect.
#
# This is the ONLY copy of the served-chunk assertion. Do not add a second one elsewhere (for
# example as a script under ts/tests/): a second copy would not be pinned by this gate and would
# drift from it.
#
# Script-global, not `local`: the EXIT trap fires after smoke_consoles has returned and its locals
# have gone out of scope, and under `set -u` a trap that reads a dead local dies with `unbound
# variable` — the measured PR 270 failure recorded on load_oci_cleanup above. An EXIT trap and not
# the RETURN trap the task brief asked for, for the reason recorded there too: a RETURN trap does
# NOT fire when `set -e` aborts a function from inside, which is exactly the path that would leak a
# container.
CONSOLE_SMOKE_NAMES=""
# SMA-675 D6: the per-run Docker network of the console smoke. Script-global for the same reason
# as CONSOLE_SMOKE_NAMES: the EXIT trap reads it after smoke_consoles has returned.
CONSOLE_SMOKE_NETWORK=""

console_smoke_cleanup() {
  local n
  for n in $CONSOLE_SMOKE_NAMES; do
    docker rm -f "$n" >/dev/null 2>&1 || true
  done
  CONSOLE_SMOKE_NAMES=""
  # SMA-675 D6: the network goes AFTER the containers. Docker refuses to remove a network that
  # still has endpoints.
  if [ -n "$CONSOLE_SMOKE_NETWORK" ]; then
    docker network rm "$CONSOLE_SMOKE_NETWORK" >/dev/null 2>&1 || true
  fi
  CONSOLE_SMOKE_NETWORK=""
}

# SMA-675 D2: a session id of 64 lowercase hex characters from /dev/urandom. It prints nothing and
# returns 1 when the read does not give exactly 64 hex characters.
console_new_sid() {
  local sid
  sid="$(od -An -N32 -tx1 /dev/urandom | tr -d ' \t\n')" || sid=""
  case "$sid" in
    ''|*[!0-9a-f]*) return 1 ;;
  esac
  if [ "${#sid}" -ne 64 ]; then return 1; fi
  printf '%s\n' "$sid"
}

# SMA-675 D4 step 2 and spec 6.1: the ONE argument list for `docker create` of a console
# container, the main container and the kernel control container. So the control cannot miss an
# argument that the main container has (for example PAIGASUS_SESSION_REDIS_URL, F17). One
# argument per line on stdout. <env_file> holds the fixed CONSOLE_SMOKE_ENV words, one per line.
# An empty <network> is the D6 fallback: the old memory store and no network flags. The three
# --add-host flags make the IAM, gateway and agent host calls fail at once with "connection refused". This
# function reads no global.
console_container_args() {
  local app="$1" zone="$2" zones_json="$3" network="$4" redis_url="$5" env_file="$6" line
  if [ ! -r "$env_file" ]; then
    echo "::error::${app}: the container arguments were NOT built — the fixed env file '${env_file}' is not readable." >&2
    return 1
  fi
  if [ -n "$network" ] && [ -z "$redis_url" ]; then
    echo "::error::${app}: the container arguments were NOT built — the network '${network}' was given with no Redis URL." >&2
    return 1
  fi
  while IFS= read -r line; do
    printf '%s\n' "$line"
  done < "$env_file"
  printf '%s\n' -e "PAIGASUS_ZONE=${zone}" -e "PAIGASUS_ZONES=${zones_json}"
  if [ -n "$network" ]; then
    printf '%s\n' --network "$network" \
      -e "PAIGASUS_SESSION_STORE=redis" -e "PAIGASUS_SESSION_REDIS_URL=${redis_url}" \
      --add-host iam:127.0.0.1 --add-host gateway:127.0.0.1 --add-host agent-host:127.0.0.1
  else
    printf '%s\n' -e "PAIGASUS_SESSION_STORE=memory"
  fi
  printf '%s\n' -p 0:3000
}

# SMA-675 D6: the per-run network and the Redis sidecar, one for all zones (D7). Both carry the
# label paigasus.smoke=console, so the leftovers of a killed run can be pruned (RUNBOOK). No Redis
# port is published. Readiness is a bounded `redis-cli PING` loop, one second apart; the smoke
# passes 20 tries, the self-test 2. The caller registers <name> in CONSOLE_SMOKE_NAMES and
# <network> in CONSOLE_SMOKE_NETWORK BEFORE this call, so the EXIT trap removes them after an abort.
console_smoke_redis_start() {
  local network="$1" name="$2" image="$3" tries="$4" out rc=0 i=0 pong
  case "$tries" in
    ''|*[!0-9]*|????*) tries="" ;;
  esac
  if [ -z "$tries" ] || [ "$tries" -lt 1 ]; then
    echo "::error::smoke_consoles: the Redis sidecar was NOT started — the try count '$4' is not a positive integer of at most 3 digits." >&2
    return 1
  fi
  out="$(docker network create --label paigasus.smoke=console "$network" 2>&1)" || rc=$?
  if [ "$rc" -ne 0 ]; then
    echo "::error::smoke_consoles: the per-run network ${network} was not created — docker exited ${rc}; its own message follows. The kernel rows are skipped for every zone, and the other rows run on the memory store." >&2
    printf '%s\n' "$out" >&2
    return 1
  fi
  out="$(docker run -d --name "$name" --network "$network" --label paigasus.smoke=console "$image" 2>&1)" || rc=$?
  if [ "$rc" -ne 0 ]; then
    echo "::error::smoke_consoles: the Redis sidecar ${name} did not start from ${image} — docker exited ${rc}; its own message follows. The kernel rows are skipped for every zone, and the other rows run on the memory store." >&2
    printf '%s\n' "$out" >&2
    return 1
  fi
  while [ "$i" -lt "$tries" ]; do
    pong="$(docker exec "$name" redis-cli PING 2>/dev/null)" || pong=""
    if [ "$pong" = "PONG" ]; then
      echo "  Redis sidecar ${name} answers PONG on network ${network}"
      return 0
    fi
    i=$((i + 1))
    if [ "$i" -lt "$tries" ]; then sleep 1; fi
  done
  echo "::error::smoke_consoles: the Redis sidecar ${name} did not answer PONG within ${tries} tries — the kernel rows are skipped for every zone. Its last log lines follow." >&2
  docker logs "$name" 2>&1 | tail -30 >&2 || true
  return 1
}

# SMA-675 D2: one literal SessionRecord (version 2) under pgs:sess:<sid>, valid for 10 minutes,
# with the per-run nonce smoke-<first 12 sid chars>@example.com in the email claim. `now` comes
# from the SIDECAR's clock (redis-cli TIME), not from the host: after a development Mac sleeps,
# the Docker VM clock can differ from the host clock, and the consoles read the VM clock. Ten
# minutes is far above the 30 s refresh skew (F7), and there is no refreshToken field, so no
# refresh and no IdP call can start. `10#` because a microsecond value can have a leading zero,
# and bash reads a leading zero as octal.
# WARNING, INTENTIONAL COUPLING: this literal must pass isSessionRecord in
# ts/packages/paigasus-auth/src/core/session.ts. If the record shape changes, the store deletes
# this record, and the kernel route row reds with its requireSession message. Change the literal
# here too. There is deliberately no second copy of isSessionRecord in bash.
console_seed_session() {
  local redis="$1" sid="$2" t t_rc=0 secs usecs now exp nonce rec reply reply_rc=0
  t="$(docker exec "$redis" redis-cli TIME)" || t_rc=$?
  secs="$(printf '%s\n' "$t" | sed -n 1p)" || secs=""
  usecs="$(printf '%s\n' "$t" | sed -n 2p)" || usecs=""
  case "$secs" in ''|*[!0-9]*) secs="" ;; esac
  case "$usecs" in ''|*[!0-9]*) usecs="" ;; esac
  if [ "$t_rc" -ne 0 ] || [ -z "$secs" ] || [ -z "$usecs" ]; then
    echo "::error::smoke_consoles: the session was NOT seeded — 'redis-cli TIME' on ${redis} exited ${t_rc} and did not give two integers. Its output follows." >&2
    printf '%s\n' "$t" >&2
    return 1
  fi
  now=$((10#$secs * 1000 + 10#$usecs / 1000))
  exp=$((now + 600000))
  nonce="smoke-${sid:0:12}@example.com"
  rec="{\"version\":2,\"rev\":1,\"accessToken\":\"smoke-access-token\",\"accessExpiresAt\":${exp},\"absoluteExpiresAt\":${exp},\"idToken\":\"smoke.id.token\",\"idTokenClaims\":{\"iss\":\"https://idp.example.com\",\"sub\":\"smoke-user\",\"email\":\"${nonce}\"},\"principal\":{\"principalPrn\":null,\"issuer\":\"https://idp.example.com\",\"subject\":\"smoke-user\",\"memberships\":[],\"roleGrants\":[],\"grantsAvailable\":false}}"
  reply="$(docker exec "$redis" redis-cli SET "pgs:sess:${sid}" "$rec" PX 600000)" || reply_rc=$?
  if [ "$reply_rc" -ne 0 ] || [ "$reply" != "OK" ]; then
    echo "::error::smoke_consoles: the session was NOT seeded — 'redis-cli SET' on ${redis} exited ${reply_rc} and replied '${reply}', not OK." >&2
    return 1
  fi
}

# SMA-675 D3: the kernel route row. ONE request with the seeded session cookie to the zone's
# (console) route, so the status, the Location and the body come from the same request. It passes
# only on 200 with the per-run nonce in the body. The nonce reaches the HTML only through
# toSessionView(session) in the (console) layout (F13), and that layout imports
# @paigasus/console-core, which evaluates the kernel's wasm at module scope (F1 to F4). The brand
# label is NOT a marker: the root layout puts it in the <title> of every page (F12).
# Deliberately no -L: the redirect is part of the verdict.
# The two 3xx causes have different Location values (F14). proxy.ts writes
# the bare login path, with the target in the __Host-pgs_rt cookie (SMA-974 sweep: no query, so a
# path with a token stays out of the login URL); requireSession writes returnTo=<basePath>/. The
# two Location values are tested as the END of the Location, so neither one matches the other.
# Only the requireSession 3xx is retried (<tries> requests, 1 s apart):
# a slow first Redis connect makes the store read fail (F15), and curl --retry does not retry a
# 3xx.
console_kernel_route_row() {
  local origin="$1" base_path="$2" probe_path="$3" sid="$4" name="$5" tries="$6"
  local url label nonce body w status loc curl_rc=0 g_rc retry rc=1 i=0 p proxy_login session_rt
  label="${base_path}${probe_path}"
  url="${origin}${label}"
  nonce="smoke-${sid:0:12}@example.com"
  proxy_login="${base_path}/auth/login"
  p="${base_path}/"
  session_rt="returnTo=${p//\//%2F}"
  case "$tries" in
    ''|*[!0-9]*|????*) tries="" ;;
  esac
  if [ -z "$tries" ] || [ "$tries" -lt 1 ]; then
    echo "::error::kernel row ${label}: NOT run — the try count '$6' is not a positive integer of at most 3 digits." >&2
    return 1
  fi
  body="$(mktemp "${TMPDIR:-/tmp}/paigasus-console-kernel.XXXXXX")" || body=""
  if [ -z "$body" ]; then
    echo "::error::kernel row ${label}: NOT run — mktemp failed." >&2
    return 1
  fi
  while :; do
    i=$((i + 1))
    curl_rc=0
    w="$(curl -sS -o "$body" -w '%{http_code} %{redirect_url}' --max-time 30 \
      -H "Cookie: __Host-pgs_sid=${sid}" "$url")" || curl_rc=$?
    status="${w%% *}"
    loc="${w#* }"
    retry=0
    if [ "$curl_rc" -eq 0 ] && [ "$i" -lt "$tries" ]; then
      case "$status" in
        3??)
          case "$loc" in
            *"$proxy_login") ;;
            *"$session_rt") retry=1 ;;
          esac
          ;;
      esac
    fi
    if [ "$retry" -eq 0 ]; then break; fi
    sleep 1
  done
  if [ "$curl_rc" -ne 0 ]; then
    echo "::error::kernel row ${label}: the request failed — curl exited ${curl_rc} (connection failure or timeout), so nothing was proved about the kernel." >&2
  else
    case "$status" in
      200)
        g_rc=0
        grep -F -q -- "$nonce" "$body" || g_rc=$?
        if [ "$g_rc" -eq 0 ]; then
          echo "  kernel row ${label}: 200 with the seeded session's nonce — the (console) layout ran, and it loads the kernel"
          rc=0
        elif [ "$g_rc" -eq 1 ]; then
          echo "::error::kernel row ${label}: answered 200, but the body holds no ${nonce}. So the (console) layout did not render this session: the probe route is not in (console) any more, or a Suspense boundary streams a 200 around a redirect. The brand label is not proof, because every page holds it." >&2
        else
          echo "::error::kernel row ${label}: NOT checked — grep exited ${g_rc} on the response body." >&2
        fi
        ;;
      3??)
        case "$loc" in
          *"$proxy_login")
            echo "::error::kernel row ${label}: redirected (${status}) to '${loc}' — the proxy did not see the session cookie. Check the Cookie header of this request; the session store is not the cause." >&2
            ;;
          *"$session_rt")
            echo "::error::kernel row ${label}: requireSession found no session after ${i} requests (${status} to '${loc}'). Three causes: the seeded record no longer passes isSessionRecord (ts/packages/paigasus-auth/src/core/session.ts; change console_seed_session), the store wiring (PAIGASUS_SESSION_REDIS_URL in console_container_args), or a slow first Redis connect." >&2
            ;;
          *)
            echo "::error::kernel row ${label}: redirected (${status}) to '${loc}', which is neither the proxy login redirect nor the requireSession redirect." >&2
            ;;
        esac
        ;;
      404)
        echo "::error::kernel row ${label}: answered 404 — the route is gone. Next answers from the ROOT not-found, and the (console) layout never runs. Add the zone's route to console_probe_path_for." >&2
        ;;
      5??)
        echo "::error::kernel row ${label}: answered ${status} — the kernel's wasm did not load, or the runtime configuration is wrong. The last log lines of ${name} follow." >&2
        docker logs "$name" 2>&1 | tail -30 >&2 || true
        ;;
      *)
        echo "::error::kernel row ${label}: answered '${status}', not 200." >&2
        ;;
    esac
  fi
  rm -f "$body"
  return "$rc"
}

# SMA-675 D4: the kernel control row. It proves that the kernel route row can see a kernel
# failure. It runs on every images.yml smoke run, so the control cannot go stale. The work is in
# console_kernel_control_probe; this function owns the control container's life. It registers the
# name BEFORE docker create, so the EXIT trap removes the container after an abort, and it keeps
# the name registered (a `docker rm -f` of a removed container is harmless). SMA-675 Q2: it
# removes the container as soon as the row finishes, on every path, to limit the disk use of the
# images.yml job. A failed remove is a warning only; the EXIT-trap cleanup removes it again.
# This is the one row function that writes a global (the cleanup registry), because D4 requires
# the registration before docker create.
console_kernel_control_row() {
  local app="$1" ctl rc=0 rm_out rm_rc=0 tmp
  ctl="smoke-${app}-nokernel-$$"
  CONSOLE_SMOKE_NAMES="${CONSOLE_SMOKE_NAMES:-} ${ctl}"
  tmp="$(mktemp -d "${TMPDIR:-/tmp}/paigasus-console-control.XXXXXX")" || tmp=""
  if [ -z "$tmp" ]; then
    echo "::error::${app}: kernel control row NOT run — mktemp failed." >&2
    return 1
  fi
  console_kernel_control_probe "$ctl" "$tmp" "$@" || rc=$?
  rm_out="$(docker rm -f "$ctl" 2>&1)" || rm_rc=$?
  if [ "$rm_rc" -ne 0 ]; then
    echo "::warning::${app}: the kernel control container ${ctl} was not removed (docker exited ${rm_rc}); the EXIT-trap cleanup removes it again." >&2
    printf '%s\n' "$rm_out" >&2
  fi
  rm -rf "$tmp"
  return "$rc"
}

# SMA-675 D4 steps 1 to 5, called only by console_kernel_control_row.
# 1. The image's OWN node (the runtime base has no shell) walks the server chunks and prints every
#    file whose name matches *paigasus_wasm_bg*.wasm (the glob of ts/Dockerfile and moon.yml). At
#    least one is required, and EVERY match is corrupted, so a build that writes one file per
#    layer cannot give a false control.
# 2. docker create from the SAME argument list as the main container (console_container_args).
# 3. docker cp of an 8-byte file (the wasm magic and a wrong version) over each chunk. The file is
#    0644: docker cp makes it root-owned, and a 0600 file then fails with EACCES, not with a
#    compile error.
# 4. docker start, wait for <basePath>/healthz (the public route loads no kernel; /readyz answers
#    503 here, F18), seed a new sid, and send the kernel row's request.
# 5. Pass only on a 5xx AND the kernel line in the FULL log: Next preloads route modules at start,
#    so the compile error can come before the request.
console_kernel_control_probe() {
  local ctl="$1" tmp="$2" app="$3" image="$4" base_path="$5" probe_path="$6" redis="$7" args_file="$8" kernel_line="$9"
  local out rc=0 n path line port origin status sid code logs_rc=0 g_rc=0 cargs
  cargs=()
  local chunk_js='
const fs = require("fs");
const out = [];
const walk = (d) => {
  for (const e of fs.readdirSync(d, { withFileTypes: true })) {
    const p = d + "/" + e.name;
    if (e.isDirectory()) { walk(p); } else if (/paigasus_wasm_bg.*\.wasm$/.test(e.name)) { out.push(p); }
  }
};
walk(process.argv[1]);
console.log(out.join("\n"));
'
  if [ -z "$kernel_line" ]; then
    echo "::error::${app}: kernel control row NOT run — the kernel line is empty; set CONSOLE_KERNEL_LINE to the M4 literal." >&2
    return 1
  fi
  out="$(docker run --rm --entrypoint /nodejs/bin/node "$image" -e "$chunk_js" "/app/apps/${app}/.next/server/chunks")" || rc=$?
  if [ "$rc" -ne 0 ]; then
    echo "::error::${app}: kernel control row NOT run — the chunk walk exited ${rc} on ${image}." >&2
    return 1
  fi
  printf '%s\n' "$out" | sed '/^$/d' > "$tmp/chunks"
  n="$(wc -l < "$tmp/chunks" | tr -d ' ')" || n=""
  case "$n" in ''|*[!0-9]*) n=0 ;; esac
  if [ "$n" -lt 1 ]; then
    echo "::error::${app}: kernel control row NOT run — found 0 *paigasus_wasm_bg*.wasm files under /app/apps/${app}/.next/server/chunks in ${image}; at least 1 is required. A bundler that inlines the wasm into a JS chunk also gives 0." >&2
    return 1
  fi
  printf '\000asm\377\000\000\000' > "$tmp/bad.wasm"
  chmod 0644 "$tmp/bad.wasm"
  while IFS= read -r line; do
    cargs[${#cargs[@]}]="$line"
  done < "$args_file"
  out="$(docker create --name "$ctl" "${cargs[@]}" "$image" 2>&1)" || rc=$?
  if [ "$rc" -ne 0 ]; then
    echo "::error::${app}: the kernel control container ${ctl} was not created from ${image} — docker exited ${rc}; its own message follows." >&2
    printf '%s\n' "$out" >&2
    return 1
  fi
  while IFS= read -r path; do
    out="$(docker cp "$tmp/bad.wasm" "${ctl}:${path}" 2>&1)" || rc=$?
    if [ "$rc" -ne 0 ]; then
      echo "::error::${app}: kernel control row NOT run — docker cp exited ${rc} on ${path}; its own message follows." >&2
      printf '%s\n' "$out" >&2
      return 1
    fi
  done < "$tmp/chunks"
  out="$(docker start "$ctl" 2>&1)" || rc=$?
  if [ "$rc" -ne 0 ]; then
    echo "::error::${app}: the kernel control container ${ctl} did not start — docker exited ${rc}; its own message follows." >&2
    printf '%s\n' "$out" >&2
    return 1
  fi
  port="$(docker port "$ctl" 3000/tcp | sed -n 1p)" || port=""
  port="${port##*:}"
  case "$port" in
    ''|*[!0-9]*)
      echo "::error::${app}: kernel control row NOT run — no host port for ${ctl} ('${port}'). Its last log lines follow." >&2
      docker logs "$ctl" 2>&1 | tail -30 >&2 || true
      return 1
      ;;
  esac
  origin="http://127.0.0.1:${port}"
  status="$(curl -s -o /dev/null -w '%{http_code}' --max-time 5 --retry 20 --retry-delay 1 \
    --retry-all-errors "${origin}${base_path}/healthz")" || status=""
  if [ "$status" != "200" ]; then
    echo "::error::${app}: the kernel control container never answered 200 on ${base_path}/healthz (HTTP ${status:-no response}), so it cannot tell 'started' from 'broken'. Its last log lines follow." >&2
    docker logs "$ctl" 2>&1 | tail -30 >&2 || true
    return 1
  fi
  sid="$(console_new_sid)" || sid=""
  if [ -z "$sid" ]; then
    echo "::error::${app}: kernel control row NOT run — no session id could be read from /dev/urandom." >&2
    return 1
  fi
  if ! console_seed_session "$redis" "$sid"; then
    return 1
  fi
  code="$(curl -s -o /dev/null -w '%{http_code}' --max-time 30 \
    -H "Cookie: __Host-pgs_sid=${sid}" "${origin}${base_path}${probe_path}")" || code=""
  docker logs "$ctl" > "$tmp/ctl.log" 2>&1 || logs_rc=$?
  if [ "$logs_rc" -ne 0 ]; then
    echo "::error::${app}: kernel control row NOT checked — docker logs exited ${logs_rc} on ${ctl}." >&2
    return 1
  fi
  grep -F -q -- "$kernel_line" "$tmp/ctl.log" || g_rc=$?
  case "$code" in
    5??)
      if [ "$g_rc" -eq 0 ]; then
        echo "  ${app}: kernel control: ${base_path}${probe_path} answers ${code} with ${n} corrupted wasm chunk(s), and the log holds '${kernel_line}' — the kernel route row can see a kernel failure"
        return 0
      fi
      if [ "$g_rc" -eq 1 ]; then
        echo "::error::${app}: the kernel control answered ${code} for a reason that is not the kernel — its full log holds no '${kernel_line}'. Check that the control container gets the same arguments as the main one (console_container_args). Its last log lines follow." >&2
      else
        echo "::error::${app}: kernel control row NOT checked — grep exited ${g_rc} on the control log." >&2
      fi
      tail -30 "$tmp/ctl.log" >&2 || true
      return 1
      ;;
    200)
      echo "::error::${app}: the kernel control answered 200 with every wasm chunk corrupted — the kernel route row cannot see a kernel failure. This is the defect SMA-675 closes." >&2
      return 1
      ;;
    *)
      echo "::error::${app}: the kernel control answered '${code:-no response}', not a 5xx. Its last log lines follow." >&2
      tail -30 "$tmp/ctl.log" >&2 || true
      return 1
      ;;
  esac
}

# SMA-675 Q5: the kernel control row runs only on the images.yml paths. release.yml's "Smoke this
# service" step sets PAIGASUS_SMOKE_KERNEL_CONTROL to off. An UNSET variable means on, so a
# missing setting runs more checks, not fewer. Any other value, the empty string included, is a
# usage error. It prints the first argument of smoke_consoles. The dispatch arms call it; no row
# function reads the variable.
kernel_control_flag() {
  case "${PAIGASUS_SMOKE_KERNEL_CONTROL-on}" in
    on) echo "--kernel-control=on" ;;
    off) echo "--kernel-control=off" ;;
    *)
      echo "::error::PAIGASUS_SMOKE_KERNEL_CONTROL must be 'on' or 'off' (unset means on), not '${PAIGASUS_SMOKE_KERNEL_CONTROL-}'." >&2
      return 1
      ;;
  esac
}

# SMA-671: whether the staged-tree parity row must find a host build. images.yml makes a host build
# and sets CONSOLE_PARITY_REQUIRED to 1 on its two console smoke steps. release.yml has no host
# build and does not set it, so an UNSET value must mean "not required": a release must not red for
# want of a host build. That is the OPPOSITE polarity of PAIGASUS_SMOKE_KERNEL_CONTROL, on purpose.
# Unset, empty or 0 means not required, and 1 means required. Any other value (true, yes, ' 1') is a
# usage error, so a typo cannot turn the gate off silently. It prints the second argument of
# smoke_consoles. The dispatch arms call it; no row function reads the variable (the SMA-675 rule).
parity_required_flag() {
  case "${CONSOLE_PARITY_REQUIRED-}" in
    ''|0) echo "--parity=optional" ;;
    1) echo "--parity=required" ;;
    *)
      echo "::error::CONSOLE_PARITY_REQUIRED must be '0' or '1' (unset or empty means 0), not '${CONSOLE_PARITY_REQUIRED-}'." >&2
      return 1
      ;;
  esac
}

# A FULL, schema-valid dummy runtime configuration, not just PAIGASUS_ZONE and PAIGASUS_ZONES. All
# consoles validate their ENTIRE runtime config (@paigasus/auth's OIDC/session shape,
# @paigasus/discovery's PAIGASUS_SERVICES, and PAIGASUS_IAM_GRPC_URL — see ts/apps/<app>/lib/
# config.ts) on the FIRST request, and a missing or malformed variable throws "Invalid runtime
# configuration", which the app renders as a 500. From the outside that 500 looks exactly like a
# missing .next/static — both leave the page with no chunk URL to find — so without this block the
# assertion cannot tell "not staged" from "not configured" apart.
#
# One shared array covers the three zones: iam-console only requires an "iam" entry in
# PAIGASUS_SERVICES, gateway-console requires both "iam" AND "gateway"
# (ts/apps/gateway-console/lib/config.ts), and agents-console requires both "iam" AND "agents", plus
# PAIGASUS_AGENTS_GRPC_URL (ts/apps/agents-console/lib/config.ts, SMA-799). So the map below carries
# all three unconditionally. gateway-console also reads PAIGASUS_AGENTS_GRPC_URL (its approvals page),
# as an optional key. iam-console ignores it.
#
# WARNING, INTENTIONAL COUPLING: a new required key added to a console's lib/config.ts schema makes
# this array stale and turns every 200 here into a 500. That is supposed to fail LOUDLY — add the
# key here; do NOT add a fallback in the app or relax the assertions below.
# SMA-675: the array holds only the values that do not depend on the run. The session store env
# (redis and its URL, or the memory store in the D6 fallback) comes from console_container_args.
CONSOLE_SMOKE_ENV=(
  -e "PAIGASUS_OIDC_ISSUER=https://idp.example.com"
  -e "PAIGASUS_OIDC_CLIENT_ID=dummy-client"
  -e "PAIGASUS_OIDC_CLIENT_SECRET=dummy-secret"
  -e "PAIGASUS_PUBLIC_ORIGIN=https://console.example.com"
  -e "PAIGASUS_SERVICES={\"iam\":\"http://iam:8080\",\"gateway\":\"http://gateway:8080\",\"agents\":\"http://agent-host:8086\"}"
  -e "PAIGASUS_IAM_GRPC_URL=http://iam:9090"
  -e "PAIGASUS_AGENTS_GRPC_URL=http://agent-host:9096"
)

# SMA-670 gap 3: the wall-clock bound, in seconds, on the smoke row that runs the image's own
# HEALTHCHECK program with `docker exec`. The program's own fetch signal (2500 ms, ts/Dockerfile)
# ends a hang first; this bound is for a hang that the signal does not end.
CONSOLE_HC_DEADLINE=20

# SMA-675 D1: the session store of the console smoke. This is the SAME digest as the kind tier's
# Redis. The other copy is ci/kind/manifests/redis.yaml. No check compares the two copies (SMA-675
# Q3). Refresh the two together.
CONSOLE_SMOKE_REDIS_IMAGE="redis:7.4-alpine@sha256:858f009f9709ce576febc734aa78b8f6d624b82571f9ddb6bda4377c833b3499"

# SMA-675 D4 step 5: the line that the kernel control container must log when its wasm chunk is
# corrupt. MEASURED in M4 (the PR description records the full line and when it appears). The row
# searches the FULL log, because Next preloads route modules at start.
CONSOLE_KERNEL_LINE="CompileError"

# --- SMA-670 smoke rows ----------------------------------------------------------------------------
# smoke_consoles calls each function in this section as `<fn> … || ec=1`. Because of the `||`,
# errexit is OFF inside them: each one checks the rc of every command itself and must not depend on
# `set -e`. Each one keeps its JS program in a `local`, so it needs no global except ROOT (and
# with_deadline, for the HEALTHCHECK row). ci/images/console-selftest.sh copies them out of this
# file with awk and calls them in this same `|| rc=$?` shape against a stub `docker`.
# SMA-688: each image row takes `<app> <image>`. The image is the one smoke_consoles tests:
# `<app>:dev` from build-console, or `paigasus-<key>:dev` from load-oci. A row never builds an
# image name from `<app>` itself, or it would test a different image than the smoke run.

# Spec § 5.5 assertion 4 (SMA-513) — staged-tree parity, a row of its own since SMA-671.
# console_staged_parity_row <app> <image> <required|optional>. ts/Dockerfile's staging of
# .next/static and public/ and ts/apps/<app>/moon.yml's `build` script are a SECOND staging site
# each, created deliberately; this is what keeps the two from drifting apart.
#
# It compares the staged TREES, not the two scripts' text, so the two divergences the Task 2
# review recorded are tolerated by construction: moon.yml's `rm -rf .next/static` before
# `next build` (the Dockerfile needs no counterpart — `**/.next` in ts/.dockerignore makes every
# builder start cold) and moon.yml's app-name prefix on its two error messages both leave the
# staged tree identical.
#
# The third argument says whether a host build must exist. smoke_consoles passes it from its
# --parity= word, which parity_required_flag derives from CONSOLE_PARITY_REQUIRED at dispatch
# level; this row never reads the variable (the SMA-675 rule). images.yml makes a host build and
# asks for `required`. release.yml has no host build and gets `optional`.
console_staged_parity_row() {
  local app="${1:-}" image="${2:-}" parity="${3:-}" rc=0 tree_js
  local host_std host_static host_id host_public host_list img_rc img_out img_public img_list img_dirs host_dirs
  case "$parity" in
    required|optional) ;;
    *)
      echo "::error::${app}: console_staged_parity_row: the third argument must be required or optional, not '${parity}'." >&2
      return 1
      ;;
  esac
  # Walks the image's staged tree with the image's OWN node — the runtime base is distroless and
  # has no shell, so there is no `find` in there to call. Prints `public=0|1` on line 1 and one
  # staged .next/static path per line after it, with the BUILD_ID directory rewritten to the
  # literal <BUILD_ID>. MEASURED (SMA-513): Next generates BUILD_ID as a random nanoid — no
  # next.config.ts in this repo sets generateBuildId — so the host build and the image build never
  # share one, and an un-normalised comparison of the two trees can NEVER pass. Sorting is left to
  # the caller, which puts both sides through the same `LC_ALL=C sort`: also MEASURED, node's
  # Array.sort and the host's `sort` disagreed on `chunks/3_j6cf7txpq_5.js` vs
  # `chunks/3h4osm35n9wui.js`, which would have reported drift between two byte-identical trees.
  tree_js='
const fs = require("fs");
const root = process.argv[1];
const id = fs.readFileSync(root + "/.next/BUILD_ID", "utf8").trim();
const walk = (d, p = "") =>
  fs.readdirSync(d, { withFileTypes: true })
    .flatMap((e) => (e.isDirectory() ? walk(d + "/" + e.name, p + e.name + "/") : [p + e.name]));
const rel = walk(root + "/.next/static")
  .map((f) => (id !== "" && f.indexOf(id + "/") === 0 ? "<BUILD_ID>/" + f.slice(id.length + 1) : f));
console.log(["public=" + (fs.existsSync(root + "/public") ? "1" : "0")].concat(rel).join("\n"));
'
  host_std="$ROOT/ts/apps/${app}/.next/standalone/apps/${app}"
  host_static="$host_std/.next/static"
  if [ ! -d "$host_static" ]; then
    if [ "$parity" = required ]; then
      echo "::error::${app}: no host build at ${host_static}, and parity is required (CONSOLE_PARITY_REQUIRED=1) — staged-tree parity was required but NOT checked. Run 'moon run ${app}-ts:build --upstream none' before the smoke." >&2
      return 1
    fi
    # Not required: it says so out loud rather than passing silently, because a check that quietly
    # skips is the failure mode this repository has paid for repeatedly. The absence of a host
    # build is not a defect here: release.yml and a plain local run have none. images.yml makes
    # one and asks for `required`, so there this arm is the error above.
    echo "  ${app}: no host build at ${host_static}; staged-tree parity NOT CHECKED this run (images.yml makes a host build and sets CONSOLE_PARITY_REQUIRED=1; this run did not — run 'moon run ${app}-ts:build' first to check it)"
    return 0
  fi
  # Two causes, two messages, and the rc separates them. node's own uncaught ENOENT on
  # .next/static (or on .next/BUILD_ID) exits 1, and only THAT says the staging copy did not run.
  # docker refusing the image exits 125/126/127 before node starts, which proves nothing about
  # staging at all. stderr is captured rather than discarded: the tool's own message names the
  # cause.
  img_rc=0
  img_out="$(docker run --rm --entrypoint /nodejs/bin/node "$image" \
    -e "$tree_js" "/app/apps/${app}" 2>&1)" || img_rc=$?
  if [ "$img_rc" -eq 1 ]; then
    echo "::error::${app}: /app/apps/${app}/.next/static is absent or unreadable inside the image — the staging copy in ts/Dockerfile did not run. node's message follows." >&2
    printf '%s\n' "$img_out" >&2
    return 1
  elif [ "$img_rc" -ne 0 ]; then
    echo "::error::${app}: staged-tree parity NOT checked — docker exited ${img_rc} on ${image} before node ran, so the image is missing or unreadable and nothing was proved about staging. Its message follows." >&2
    printf '%s\n' "$img_out" >&2
    return 1
  elif [ -z "$img_out" ]; then
    echo "::error::${app}: the staged-tree walk exited 0 but printed nothing — that is neither a staging failure nor a docker failure; inspect ${image} by hand." >&2
    return 1
  fi
  # Line 1 is the public= marker, the rest is the tree. `sed -n 1p` / `sed -n '2,$p'` read their
  # whole input; neither is an early-exit reader.
  img_public="$(printf '%s\n' "$img_out" | sed -n 1p)"
  img_list="$(printf '%s\n' "$img_out" | sed -n '2,$p' | LC_ALL=C sort)"
  host_public="public=0"
  if [ -d "$host_std/public" ]; then host_public="public=1"; fi
  host_id="$(cat "$host_std/.next/BUILD_ID" 2>/dev/null)" || host_id=""
  if [ -z "$host_id" ]; then
    echo "::error::${app}: the host build at ${host_std} has no .next/BUILD_ID — that build is broken or half-written; re-run 'moon run ${app}-ts:build'." >&2
    return 1
  fi
  host_list="$(cd "$host_static" && find . -type f | sed 's#^\./##' \
    | sed "s#^${host_id}/#<BUILD_ID>/#" | LC_ALL=C sort)" || host_list=""
  if [ "$img_public" != "$host_public" ]; then
    echo "::error::${app}: the image staged ${img_public} but the host build staged ${host_public} — ts/Dockerfile and ts/apps/${app}/moon.yml disagree on staging public/." >&2
    rc=1
  fi
  if [ "$img_list" != "$host_list" ]; then
    # Two distinct causes produce a difference here, and they send a reader to different places,
    # so they get different messages. A missing or partial staging copy changes which TOP-LEVEL
    # directories exist under .next/static; two builds of different source keep the same
    # directories and change only the content-hashed file names inside them.
    #
    # ASSUMPTION, recorded deliberately: a host build and an image build of the SAME source
    # produce the same chunk file names. Measured true here — Turbopack derives them from content —
    # but nothing enforces it. Four things would break it, and all four are toolchain events rather
    # than code changes: a Next or Turbopack bump that changes chunk hashing; a compile-time
    # variable that differs between the host build and the builder stage; the platform split
    # (macOS host against a linux builder; it does not apply in images.yml, where both builds run
    # on the same runner); and the Dockerfile's filtered `pnpm install` resolving a different
    # optional platform dependency. When it breaks it breaks on EVERY run, loudly, into the branch
    # below whose message already says this is not a Dockerfile-vs-moon.yml drift. That is an
    # acceptable failure shape, so there is no shape-only fallback here on purpose.
    img_dirs="$(printf '%s\n' "$img_list" | sed 's#/.*##' | LC_ALL=C sort -u)"
    host_dirs="$(printf '%s\n' "$host_list" | sed 's#/.*##' | LC_ALL=C sort -u)"
    if [ "$img_dirs" != "$host_dirs" ]; then
      echo "::error::${app}: the image's staged .next/static holds different top-level directories from the host build's — ts/Dockerfile and ts/apps/${app}/moon.yml have drifted. Diff (< host, > image) follows." >&2
    elif [ "$parity" = required ]; then
      # images.yml: the host build is fresh and from the same commit as the image, so "re-run the
      # host build" is wrong advice here.
      echo "::error::${app}: the image's staged .next/static holds the same directories as the host build's but different files. Both builds come from the same commit in this run (CONSOLE_PARITY_REQUIRED=1), so this is most probably the chunk-name assumption failing (docs/ops/RUNBOOK-containers.md section 6), not a ts/Dockerfile vs ts/apps/${app}/moon.yml drift. Do NOT delete .next to silence it; the RUNBOOK names the rollback. Diff (< host, > image) follows." >&2
    else
      echo "::error::${app}: the image's staged .next/static holds the same directories as the host build's but different files, so the two were built from DIFFERENT sources. Re-run 'moon run ${app}-ts:build' so this parity claim compares like with like; on its own this is NOT a ts/Dockerfile vs ts/apps/${app}/moon.yml drift. If a FRESH build does not clear this, that is a finding — report it; do NOT delete .next to silence it, because that only moves this check into its 'not checked' arm. Diff (< host, > image) follows." >&2
    fi
    diff <(printf '%s\n' "$host_list") <(printf '%s\n' "$img_list") >&2 || true
    rc=1
  elif [ "$rc" -eq 0 ]; then
    echo "  ${app}: staged tree matches the host build ($(printf '%s\n' "$img_list" | grep -c . || true) files, ${img_public})"
  fi
  return "$rc"
}

# SMA-671 (spec § 4.2, AC 9): the host build of images.yml runs in the checkout that the later image
# builds use as their Docker context. .dockerignore filters a context, .gitignore does not, and
# release.yml builds from a clean checkout. So a host artifact that ts/.dockerignore does not
# exclude, a tracked file that the build rewrote, and any new file under rs/crates/bindings (the
# named context `bindings`, which has no .dockerignore) would give the two workflows different
# image inputs. This prints one ::error:: per such path and returns 1. It understands only the two
# pattern forms that ts/.dockerignore uses: `<name>` (the top level of ts/) and `**/<name>` (any
# depth), where <name> holds no `/` and may hold a glob. It refuses any other form (a `!`
# exception, a `/` inside the name), fail closed. `git status --ignored=matching` lists an ignored
# directory once, not each file in it; `-z` keeps a path with a space whole.
docker_context_leaks() {
  local ignore="$ROOT/ts/.dockerignore" line name n=0 i st st_rc=0 rec xy path rel rest comp first excluded leaks=0
  local -a pat_any pat_name
  if [ ! -r "$ignore" ]; then
    echo "::error::docker context NOT checked — ${ignore} is not readable." >&2
    return 1
  fi
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
      ''|'#'*) continue ;;
    esac
    case "$line" in
      '**/'*) name="${line#\*\*/}"; pat_any[n]=1 ;;
      *) name="$line"; pat_any[n]=0 ;;
    esac
    case "$name" in
      ''|'!'*|*/*|*' '*)
        echo "::error::docker context NOT checked — cannot read the pattern '${line}' in ts/.dockerignore. docker_context_leaks in ci/images/run.sh knows only '<name>' and '**/<name>', where <name> holds no '/'. Extend it for the new form." >&2
        return 1
        ;;
    esac
    pat_name[n]="$name"
    n=$((n + 1))
  done < "$ignore"
  st="$(mktemp "${TMPDIR:-/tmp}/paigasus-context.XXXXXX")" || st=""
  if [ -z "$st" ]; then
    echo "::error::docker context NOT checked — mktemp failed." >&2
    return 1
  fi
  git -C "$ROOT" status --porcelain=v1 -z --ignored=matching --untracked-files=normal \
    -- ts rs/crates/bindings > "$st" 2> "$st.err" || st_rc=$?
  if [ "$st_rc" -ne 0 ]; then
    echo "::error::docker context NOT checked — git status exited ${st_rc} in ${ROOT}. Its message follows." >&2
    cat "$st.err" >&2 || true
    rm -f "$st" "$st.err"
    return 1
  fi
  while IFS= read -r -d '' rec; do
    xy="${rec:0:2}"
    path="${rec:3}"
    case "$xy" in
      # A rename or a copy has its source path as the next record.
      R*|C*) IFS= read -r -d '' rest || true ;;
    esac
    excluded=0
    case "$path" in
      ts/*)
        rel="${path#ts/}"
        rel="${rel%/}"
        rest="$rel"
        first=1
        while [ -n "$rest" ] && [ "$excluded" -eq 0 ]; do
          comp="${rest%%/*}"
          i=0
          while [ "$i" -lt "$n" ]; do
            if [ "${pat_any[$i]}" -eq 1 ] || [ "$first" -eq 1 ]; then
              # shellcheck disable=SC2254 # a glob on purpose, as in .dockerignore
              case "$comp" in ${pat_name[$i]}) excluded=1 ;; esac
            fi
            i=$((i + 1))
          done
          if [ "$comp" = "$rest" ]; then rest=""; else rest="${rest#*/}"; fi
          first=0
        done
        ;;
    esac
    if [ "$excluded" -eq 0 ]; then
      echo "::error::docker context: '${path}' (git status '${xy}') is in the image build context of images.yml, but not of release.yml, which builds from a clean checkout." >&2
      leaks=$((leaks + 1))
    fi
  done < "$st"
  rm -f "$st" "$st.err"
  if [ "$leaks" -ne 0 ]; then
    echo "::error::docker context: ${leaks} path(s) above. ts/.dockerignore does not exclude them, or they are under rs/crates/bindings (the named context 'bindings', which has no .dockerignore). Add the pattern to ts/.dockerignore, or stop the host build from writing the file." >&2
    return 1
  fi
  echo "  docker context: no host artifact outside ts/.dockerignore under ts/, and no new or changed file under rs/crates/bindings"
  return 0
}

# R-NODE (SMA-670 gap 1). The runtime base pins only the Node MAJOR (distroless publishes no
# patch-level tags), so nothing else records which Node the image runs. This row prints it. A
# different major, an unparseable version or an unreadable .prototools pin is an error. A different
# minor or patch is a WARNING and the row stays green (SMA-670 D1): no change in this repository can
# make the patch equal, because the runtime tag `nonroot` holds no version and the digest is the only
# pin. It needs only the image, not a running container. stdout only is parsed; docker's own stderr
# passes through.
console_node_version_row() {
  local app="$1" image="$2" pin ver_out ver_rc=0 line maj min pat pmaj pmin ppat advice
  local pin_re='^([0-9]+)\.([0-9]+)\.([0-9]+)$' ver_re='^v([0-9]+)\.([0-9]+)\.([0-9]+)$'
  pin="$(sed -n 's/^node = "\([0-9.]*\)"$/\1/p' "$ROOT/.prototools")" || pin=""
  if ! [[ $pin =~ $pin_re ]]; then
    echo "::error::${app}: runtime Node version NOT checked — no node = \"X.Y.Z\" pin in .prototools." >&2
    return 1
  fi
  pmaj="${BASH_REMATCH[1]}"; pmin="${BASH_REMATCH[2]}"; ppat="${BASH_REMATCH[3]}"
  ver_out="$(docker run --rm --entrypoint /nodejs/bin/node "$image" --version)" || ver_rc=$?
  if [ "$ver_rc" -ne 0 ]; then
    echo "::error::${app}: runtime Node version NOT checked — docker exited ${ver_rc} on ${image} before node printed a version, so the image is missing or unreadable." >&2
    return 1
  fi
  line="$(printf '%s\n' "$ver_out" | sed -n 1p)" || line=""
  if ! [[ $line =~ $ver_re ]]; then
    echo "::error::${app}: could not parse the runtime Node version from '${line}' — /nodejs/bin/node --version must print vX.Y.Z." >&2
    return 1
  fi
  maj="${BASH_REMATCH[1]}"; min="${BASH_REMATCH[2]}"; pat="${BASH_REMATCH[3]}"
  if [ "$maj" -ne "$pmaj" ]; then
    echo "::error::${app}: the runtime image runs Node ${line#v}, but .prototools pins ${pin} — a different major; the runtime FROM line in ts/Dockerfile and .prototools disagree." >&2
    return 1
  fi
  if [ "$min" -ne "$pmin" ] || [ "$pat" -ne "$ppat" ]; then
    if [ "$min" -lt "$pmin" ] || { [ "$min" -eq "$pmin" ] && [ "$pat" -lt "$ppat" ]; }; then
      advice="The runtime is older: a later runtime digest refresh closes the gap."
    else
      advice="The runtime is newer: bump .prototools and the builder FROM line together."
    fi
    echo "::warning::${app}: the runtime image runs Node ${line#v}, .prototools pins ${pin}. distroless publishes no patch-level tags, so only the major is held. ${advice}" >&2
    echo "  ${app}: runtime Node ${line#v}, same major as .prototools ${pin} (minor/patch differ, see the warning)"
    return 0
  fi
  echo "  ${app}: runtime Node ${line#v} matches .prototools"
}

# R-CONFIG (SMA-670 gap 2c, the behavioural half). Two reads of the image, and both need only the
# image. (1) Config.Env must hold no PAIGASUS_* key; the error names the key, never the value.
# (2) The image's own node walks /app without following symlinks, and no file whose base name
# starts with `.env` may be there outside node_modules: Next loads `.env*` from the server's own
# directory at runtime, so a value in such a file is baked configuration. A dependency can ship an
# `.env.example`, so a path with a node_modules directory in it is not reported. The walk still
# counts those files, and a count under 100 means that it read the wrong tree. Both zones measure
# well over 1000 files; the per-zone count moves with every dependency bump, so the floor is set
# far below either zone's count rather than pinned to a value that goes stale (SMA-670 review
# finding 5: an earlier comment named 1367 and 1324, and a later measurement already read 1353).
console_image_config_row() {
  local app="$1" image="$2" rc=0 env_out env_rc=0 keys key walk_out walk_rc=0 first n paths paths_rc=0
  local walk_js='
const fs = require("fs");
let walked = 0;
const found = [];
const walk = (d) => {
  for (const e of fs.readdirSync(d, { withFileTypes: true })) {
    const p = d + "/" + e.name;
    if (e.isDirectory()) { walk(p); continue; }
    walked++;
    if (e.name.startsWith(".env")) found.push(p);
  }
};
walk(process.argv[1]);
console.log(["walked=" + walked].concat(found).join("\n"));
'
  env_out="$(docker image inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$image")" || env_rc=$?
  if [ "$env_rc" -ne 0 ]; then
    echo "::error::${app}: image config NOT checked — docker image inspect exited ${env_rc} on ${image}, so the image is missing or unreadable." >&2
    rc=1
  else
    keys="$(printf '%s\n' "$env_out" | sed -n 's/^\(PAIGASUS_[^=]*\)=.*$/\1/p')" || keys=""
    if [ -n "$keys" ]; then
      while IFS= read -r key; do
        echo "::error::${image} bakes ${key} into Config.Env — console config is deployment-varying and must stay runtime-only (the value is not printed)." >&2
      done < <(printf '%s\n' "$keys")
      rc=1
    fi
  fi
  walk_out="$(docker run --rm --entrypoint /nodejs/bin/node "$image" -e "$walk_js" /app)" || walk_rc=$?
  if [ "$walk_rc" -ne 0 ]; then
    echo "::error::${app}: .env scan NOT checked — the walk exited ${walk_rc} on ${image}, so the image is missing or unreadable." >&2
    return 1
  fi
  first="$(printf '%s\n' "$walk_out" | sed -n 1p)" || first=""
  n=""
  case "$first" in walked=*) n="${first#walked=}" ;; esac
  case "$n" in ''|*[!0-9]*) n="" ;; esac
  if [ -z "$n" ] || [ "$n" -lt 100 ]; then
    echo "::error::${app}: .env scan walked ${n:-an unreadable number of ('${first}')} files under /app — too few to prove anything; the walk read the wrong tree." >&2
    return 1
  fi
  # The node_modules filter is here, not in the JS, so the self-test's stub rows exercise it.
  # grep -v rc 1 means "every path was under node_modules", which leaves `paths` empty. Under
  # pipefail, this pipeline's own rc is grep's rc (printf and sed do not fail here), so rc 0/1
  # both read as today; rc > 1 means grep itself could not run, and a silent paths="" there would
  # be a false-clear on a secret scan (global-constraints.md: a grep rc > 1 needs its own
  # ::error::, per assert_console_pins's cf_from_rc/cf_mount_rc precedent).
  paths="$(printf '%s\n' "$walk_out" | sed -n '2,$p' | grep -v '/node_modules/')" || paths_rc=$?
  if [ "$paths_rc" -gt 1 ]; then
    echo "::error::${app}: .env scan NOT checked — grep exited ${paths_rc} while filtering the walk output for node_modules paths." >&2
    return 1
  fi
  if [ -n "$paths" ]; then
    echo "::error::${app}: the image holds .env file(s) under /app outside node_modules; Next loads them at runtime, so a value in them is baked configuration. The paths follow." >&2
    printf '%s\n' "$paths" >&2
    return 1
  fi
  if [ "$rc" -ne 0 ]; then return 1; fi
  echo "  ${app}: no PAIGASUS_* in Config.Env and no .env file in /app (${n} files walked)"
}

# R-HEALTH (SMA-670 gap 3). The image's OWN HEALTHCHECK program, run inside the running container.
# Nothing else in this suite executes /app/healthcheck.mjs: ts/Dockerfile writes it with a `printf`
# that carries a backtick template literal and a `%s` substitution, so an escaping or path
# regression would otherwise ship with every other row green. `docker exec` of the image's node
# needs no shell. The call runs under with_deadline, so a probe that hangs cannot hang this suite.
# Its output goes to a mktemp FILE, never to a `$( )` capture: MEASURED (SMA-670 M7), a captured
# with_deadline waits for its full deadline under bash 5, because the watchdog's orphan `sleep`
# holds the capture pipe open. A timeout is reported only when the rc is 143 or 137 AND the elapsed
# time reached the deadline; any other 137 (for example from the OOM killer) takes the "exited"
# message. A killed `docker exec` client can leave node running in the container;
# console_smoke_cleanup and the EXIT trap remove the container.
console_healthcheck_row() {
  local name="$1" app="$2" base_path="$3" deadline="$4" out hc_rc=0 start elapsed deadline_ok
  # SMA-670 review finding 2: a `case` pattern of `??????*` also refuses 6-or-more digits (for
  # example 99999999999999999999), never reaching `[ "$deadline" -lt 1 ]` on such a value. That
  # comparison overflows bash's integer test, exits 2 (an error, not a true/false answer), and the
  # `||` above it then read that 2 as "false" — so the huge deadline was ACCEPTED, fail-open.
  case "$deadline" in
    ''|*[!0-9]*|??????*) deadline_ok=0 ;;
    *) deadline_ok=1 ;;
  esac
  if [ "$deadline_ok" -eq 0 ] || [ "$deadline" -lt 1 ]; then
    echo "::error::${app}: HEALTHCHECK program NOT checked — the deadline '${deadline}' is not a positive integer number of seconds." >&2
    return 1
  fi
  out="$(mktemp "${TMPDIR:-/tmp}/paigasus-console-hc.XXXXXX")" || out=""
  if [ -z "$out" ]; then
    echo "::error::${app}: HEALTHCHECK program NOT checked — mktemp failed." >&2
    return 1
  fi
  start=$SECONDS
  with_deadline "$deadline" docker exec "$name" /nodejs/bin/node /app/healthcheck.mjs >"$out" 2>&1 || hc_rc=$?
  elapsed=$((SECONDS - start))
  if [ "$hc_rc" -eq 0 ]; then
    rm -f "$out"
    echo "  ${app}: HEALTHCHECK program /app/healthcheck.mjs exits 0"
    return 0
  fi
  if { [ "$hc_rc" -eq 143 ] || [ "$hc_rc" -eq 137 ]; } && [ "$elapsed" -ge "$deadline" ]; then
    echo "::error::${app}: the image's HEALTHCHECK program (/app/healthcheck.mjs) did not finish within ${deadline}s against a server that renders ${base_path} — the probe hangs; check the fetch timeout in ts/Dockerfile's healthcheck printf. Its output follows." >&2
  else
    echo "::error::${app}: the image's HEALTHCHECK program (/app/healthcheck.mjs) exited ${hc_rc} against a server that renders ${base_path} — check the healthcheck printf in ts/Dockerfile. Its output follows." >&2
  fi
  cat "$out" >&2 || true
  rm -f "$out"
  return 1
}

# Every `$( )` here is either guarded with `|| <var>=""` and followed by an explicit check that
# prints its own named ::error::, or provably unable to fail before its own message. That is not
# decoration: under `set -euo pipefail` an unguarded failing capture aborts the whole script on
# curl's or docker's generic message, BEFORE the branch that would have named the cause, and it
# also cancels the other console's rows.
#
# Likewise `ec=1` and never `return 1` inside the battery: one failing console must not hide the
# other, and the verdict is taken once at the end. The closing line is an `if`, not
# `[ "$ec" -eq 0 ] && echo …` — a failing `[ ]` as the last top-level command would make the
# function return 1 on its own.
smoke_consoles() {
  local spec image service app base_path console_path other others name port origin status html chunk bytes code uid console_status
  local run_out
  local run_rc sh_rc cstate
  local kernel_control kernel_ok parity redis_name work zones_json net redis_url args_file args_rc line sid cargs
  local ec=0 bad started
  # SMA-675 Q5: the first word says whether the kernel control row runs. It is an argument, not a
  # global (the SMA-670 rule); the dispatch arms derive it with kernel_control_flag. It is read
  # before the trap, so a usage error makes no docker call.
  case "${1:-}" in
    --kernel-control=on) kernel_control="on" ;;
    --kernel-control=off) kernel_control="off" ;;
    *)
      echo "::error::smoke_consoles: the first argument must be --kernel-control=on or --kernel-control=off, not '${1:-<none>}'." >&2
      return 1
      ;;
  esac
  shift
  # SMA-671: the second word says whether the staged-tree parity row must find a host build. It is
  # an argument, not a global (the SMA-675 rule); the dispatch arms derive it with
  # parity_required_flag. It is read before the trap, so a usage error makes no docker call.
  case "${1:-}" in
    --parity=required) parity="required" ;;
    --parity=optional) parity="optional" ;;
    *)
      echo "::error::smoke_consoles: the second argument must be --parity=required or --parity=optional, not '${1:-<none>}'." >&2
      return 1
      ;;
  esac
  shift
  # This REPLACES the script-global `trap load_oci_cleanup EXIT` at the top of the load-oci
  # section, exactly as `smoke()` and `rehearse` already do — harmless today because no dispatch
  # arm reaches `load_oci` and `smoke_consoles` in one process. A future arm that chains them
  # would leak the load-oci registry container SILENTLY; make that arm call `load_oci_cleanup`
  # itself, or fold both cleanups into one trap body, rather than assuming this line is inert.
  trap console_smoke_cleanup EXIT
  console_smoke_cleanup

  # The zone list comes from the caller, as `<zone>=<image>` words (SMA-688). `all-consoles`
  # passes `<zone>=<app>:dev`, the image build_console_one makes; `smoke <console-key>` passes
  # `<zone>=paigasus-<key>:dev`, the image load-oci makes from the release archive. An empty list
  # must not read as a pass.
  if [ "$#" -eq 0 ]; then
    echo "::error::smoke_consoles: called with no zones — nothing was smoked, and an empty run must not report OK." >&2
    return 1
  fi

  # SMA-675: the fixed env words go to a file, so console_container_args reads no global. The
  # PAIGASUS_ZONES JSON is the one zone list of this function: step 4 derives its other base paths
  # from it. A new zone needs an entry here.
  work="$(mktemp -d "${TMPDIR:-/tmp}/paigasus-console-smoke.XXXXXX")" || work=""
  if [ -z "$work" ]; then
    echo "::error::smoke_consoles: mktemp failed — nothing was smoked." >&2
    return 1
  fi
  printf '%s\n' "${CONSOLE_SMOKE_ENV[@]}" > "$work/env"
  zones_json='{"iam":"/iam","gateway":"/gateway","agents":"/agents"}'

  # SMA-675 D6 and D7: one network and one Redis sidecar per run, shared by all zones, as in
  # production. Both names are registered BEFORE they are created, so the EXIT trap removes them
  # after an abort. A failure skips only the kernel rows: the containers then start on the old
  # memory store with no network, and every other row still runs and reports.
  redis_name="smoke-redis-${RUN_ID}"
  CONSOLE_SMOKE_NAMES="$CONSOLE_SMOKE_NAMES $redis_name"
  CONSOLE_SMOKE_NETWORK="smoke-net-${RUN_ID}"
  kernel_ok=0
  if console_smoke_redis_start "$CONSOLE_SMOKE_NETWORK" "$redis_name" "$CONSOLE_SMOKE_REDIS_IMAGE" 20; then kernel_ok=1; else ec=1; fi

  for spec in "$@"; do
    service="${spec%%=*}"
    image="${spec#*=}"
    if [ "$service" = "$spec" ] || [ -z "$image" ]; then
      echo "::error::smoke_consoles: '${spec}' is not a <zone>=<image> word." >&2
      ec=1
      continue
    fi
    # GUARDED, because $service is now caller-supplied rather than a loop literal: app_for and
    # base_path_for print their own "unknown console: …" and return 1, and an unguarded capture
    # would abort the script there and cancel every remaining zone's rows.
    app="$(app_for "$service")" || app=""
    base_path="$(base_path_for "$service")" || base_path=""
    console_path="$(console_probe_path_for "$service")" || console_path=""
    if [ -z "$app" ] || [ -z "$base_path" ] || [ -z "$console_path" ]; then
      echo "::error::smoke_consoles: unknown console zone '${service}' — add it to app_for, base_path_for and console_probe_path_for." >&2
      ec=1
      continue
    fi
    # SMA-688: the image under test must be the one THIS checkout built — the rule assert_fresh
    # already applies to the services (spec § 5.1). Both image names carry this checkout's
    # revision label: build_console_one sets it, and load-oci keeps the archive's own labels.
    if ! assert_fresh "$image"; then
      ec=1
      continue
    fi
    # SMA-799: EVERY other base path of the zone map, not one. Step 4 probes the chunk under each.
    # (That step proves only that a basePath is in effect — see its comment — not that zones do not
    # collide.) GUARDED, as above: the helper prints its own error, and the next zone still runs.
    others="$(console_other_base_paths "$zones_json" "$base_path")" || others=""
    if [ -z "$others" ]; then
      ec=1
      continue
    fi
    name="smoke-${app}-${RUN_ID}"
    # Registered BEFORE the container is created, so a `docker run` that fails part-way still has
    # its name cleaned up. $RUN_ID is the same $$ suffix every other container name in this file
    # carries, so two concurrent runs against one daemon never collide.
    CONSOLE_SMOKE_NAMES="$CONSOLE_SMOKE_NAMES $name"

    echo "== smoke ${app} =="
    bad=0
    started=0
    # SMA-675 D4 step 2: the main container gets its arguments from console_container_args, the
    # same function as the kernel control container. `docker create` + `docker start`, not
    # `docker run -d`, so the two containers are made the same way. -p 0:3000 (in the list) asks
    # the daemon for a free ephemeral port. GUARDED, and docker's own message is printed on its
    # own lines, because a `::error::` line with an embedded newline stops being one annotation.
    if [ "$kernel_ok" -eq 1 ]; then
      net="$CONSOLE_SMOKE_NETWORK"
      redis_url="redis://${redis_name}:6379"
    else
      net=""
      redis_url=""
      echo "::error::${app}: kernel rows NOT run — the Redis sidecar is not available this run (see the error above); this container uses the memory store." >&2
    fi
    args_file="$work/args-${service}"
    args_rc=0
    console_container_args "$app" "$service" "$zones_json" "$net" "$redis_url" "$work/env" > "$args_file" || args_rc=$?
    if [ "$args_rc" -ne 0 ]; then
      ec=1; bad=1
    else
      cargs=()
      while IFS= read -r line; do
        cargs[${#cargs[@]}]="$line"
      done < "$args_file"
      run_rc=0
      run_out="$(docker create --name "$name" "${cargs[@]}" "$image" 2>&1)" || run_rc=$?
      if [ "$run_rc" -eq 0 ]; then
        run_out="$(docker start "$name" 2>&1)" || run_rc=$?
      fi
      if [ "$run_rc" -ne 0 ]; then
        echo "::error::${app}: the container did not start from ${image} — docker exited ${run_rc}; its own message follows. If the image is missing, build it first: 'ci/images/run.sh build-console ${service}', or 'build-oci' and 'load-oci' for the release archive." >&2
        printf '%s\n' "$run_out" >&2
        ec=1; bad=1
      else
        started=1
      fi
    fi

    if [ "$bad" -eq 0 ]; then
      # `sed -n 1p` reads its whole input and is the approved substitute for `head -1` (the
      # repo bans piping into an early-exit reader). It is needed because `docker port` prints one
      # line per published binding — an IPv6 line as well as the IPv4 one on some daemons — and
      # `${port##*:}` over both lines would take the second binding's port.
      port="$(docker port "$name" 3000/tcp | sed -n 1p)" || port=""
      port="${port##*:}"
      case "$port" in
        ''|*[!0-9]*)
          # A container that starts and then crashes at once also leaves `docker port` empty, so
          # the state is read to tell the two causes apart. GUARDED: the container can already be
          # gone, and `docker inspect` then exits non-zero; an empty state takes the generic arm.
          cstate="$(docker inspect -f '{{.State.Status}} {{.State.ExitCode}}' "$name" 2>/dev/null)" || cstate=""
          case "$cstate" in
            exited*|dead*)
              echo "::error::${app}: the container started and then EXITED (state/exit code: ${cstate}) before its port could be read — the image's entrypoint crashed. Its last log lines follow." >&2
              ;;
            *)
              echo "::error::${app}: could not read the published host port for container port 3000/tcp ('docker port' gave '${port:-<nothing>}', state '${cstate:-<unreadable>}') — the container started but published no port. Its last log lines follow." >&2
              ;;
          esac
          docker logs "$name" 2>&1 | tail -30 >&2 || true
          ec=1; bad=1
          ;;
      esac
    fi

    origin=""
    if [ "$bad" -eq 0 ]; then origin="http://127.0.0.1:${port}"; fi

    # Step 1: the page renders. Two curl calls, not one.
    #
    # The CANONICAL url, with NO trailing slash. Next compiles an internal, priority 308 redirect
    # for "<basePath>/" -> "<basePath>" whenever trailingSlash is false (the default; neither
    # console's next.config.ts sets it), confirmed by reading .next/routes-manifest.json out of the
    # built image. A request to "<basePath>/" without -L therefore reads a 4-byte redirect body and
    # finds no chunk URL in it — an assertion that can never pass on a correct image.
    # `-L --max-redirs 3` follows that redirect if it ever fires, so this keeps working if
    # trailingSlash is flipped to true and the redirect direction reverses. `--max-time` bounds the
    # request so a hung connection, or -L chasing an off-origin redirect (a future auth gate
    # sending this to a real IdP), cannot run the CI gate indefinitely.
    status=""
    if [ "$bad" -eq 0 ]; then
      # GUARDED: a 500 from an invalid runtime config, or any other non-2xx, must reach the named
      # message below rather than abort the script after ~20s of retries on curl's generic one.
      # `-w '%{http_code}'` on a status-only probe (-o /dev/null, no -f) carries the HTTP status
      # into that message without entangling status parsing with the page BODY the second call
      # grabs; a combined single-curl capture was considered and rejected as the more fragile.
      status="$(curl -s -o /dev/null -w '%{http_code}' --max-time 30 -L --max-redirs 3 \
        --retry 20 --retry-delay 1 --retry-all-errors "${origin}${base_path}")" || status=""
      if [ "$status" != "200" ]; then
        echo "::error::${app}: ${base_path} did not render (HTTP ${status:-no response}) — check the container's runtime configuration (CONSOLE_SMOKE_ENV above) against ts/apps/${app}/lib/config.ts, or read 'docker logs ${name}'." >&2
        docker logs "$name" 2>&1 | tail -30 >&2 || true
        ec=1; bad=1
      fi
    fi

    # The image's OWN HEALTHCHECK program (console_healthcheck_row above, SMA-670 gap 3). It runs
    # only once the page rendered, because the probe it makes is the same server's
    # <basePath>/healthz. It does not set `bad`: the chunk rows below do not depend on it.
    if [ "$bad" -eq 0 ]; then
      console_healthcheck_row "$name" "$app" "$base_path" "$CONSOLE_HC_DEADLINE" || ec=1
    fi

    # SMA-634, corrected by SMA-675 D5. The cookie-less row: a request with NO session cookie to
    # the zone's (console) route. proxy.ts answers it with a 3xx on cookie PRESENCE alone
    # (ADR-0017 decision 7), before Next routes it. So this row proves only that the proxy gate is
    # in effect. It loads no kernel code: a path that does not exist answers 307 too (measured,
    # SMA-634). The kernel proof is the kernel route row and its control, directly below.
    # Deliberately no `-L`: the redirect is the assertion, and following it would reach the IdP.
    if [ "$bad" -eq 0 ]; then
      console_status="$(curl -s -o /dev/null -w '%{http_code}' --max-time 30 --retry 5 --retry-delay 1 \
        --retry-all-errors "${origin}${base_path}${console_path}")" || console_status=""
      case "$console_status" in
        3??) echo "  ${app}: ${base_path}${console_path} redirects (${console_status}) with no session cookie — the proxy gate is in effect (the kernel rows below prove the kernel load)" ;;
        *)
          echo "::error::${app}: ${base_path}${console_path} answered '${console_status:-no response}' to a request with no session cookie — proxy.ts must redirect it (3xx), so the proxy gate is not in effect. Read 'docker logs ${name}'." >&2
          docker logs "$name" 2>&1 | tail -30 >&2 || true
          ec=1; bad=1
          ;;
      esac
    fi

    # SMA-675 D3 and D4: the kernel rows. The route row sends a seeded session (a new sid per
    # container, D7) to the same route, and passes only on 200 with the session's nonce. The
    # control row starts a second container from the same image and the same argument list, with
    # every wasm chunk corrupted, and passes only on a 5xx with the kernel line in its log. It runs
    # only on the images.yml paths (Q5).
    if [ "$kernel_ok" -eq 1 ] && [ "$bad" -eq 0 ]; then
      sid="$(console_new_sid)" || sid=""
      if [ -z "$sid" ]; then
        echo "::error::${app}: kernel route row NOT run — no session id could be read from /dev/urandom." >&2
        ec=1
      elif console_seed_session "$redis_name" "$sid"; then
        console_kernel_route_row "$origin" "$base_path" "$console_path" "$sid" "$name" 3 || ec=1
      else
        ec=1
      fi
    fi
    if [ "$kernel_ok" -eq 1 ] && [ "$args_rc" -eq 0 ]; then
      if [ "$kernel_control" = "on" ]; then
        console_kernel_control_row "$app" "$image" "$base_path" "$console_path" "$redis_name" "$args_file" "$CONSOLE_KERNEL_LINE" || ec=1
      else
        echo "  ${app}: kernel control row skipped (PAIGASUS_SMOKE_KERNEL_CONTROL=off, the release path; SMA-675 Q5)"
      fi
    fi

    html=""
    if [ "$bad" -eq 0 ]; then
      # The probe already confirmed 200, but the container can still regress between the two calls
      # — a connection drop, a timeout the probe's retries happened to dodge, or -L exceeding
      # --max-redirs — so this call is GUARDED too and carries its own, smaller retry budget: the
      # probe's 20 retries absorb the container's startup wait, and these 5 cover only a transient
      # error on a server that already answered 200.
      html="$(curl -fsSL --max-redirs 3 --max-time 30 --retry 5 --retry-delay 1 \
        --retry-all-errors "${origin}${base_path}")" || html=""
      if [ -z "$html" ]; then
        echo "::error::${app}: ${base_path} answered HTTP 200 to the status probe, but the body fetch itself failed or returned nothing (connection drop, timeout, or too many redirects) — a transport failure between the two calls, not a staging or runtime-configuration failure." >&2
        ec=1; bad=1
      fi
    fi

    # Step 2: extract one chunk URL. No pipe into an early-exit reader: `grep -oE` and `sort -u`
    # both read their whole input, and `sed -n 1p` is the approved stand-in for `head -1`.
    # GUARDED: `grep -oE` exits 1 on no match even after reading everything, and under
    # `set -o pipefail` an unguarded assignment from that pipeline would abort the script here
    # instead of reaching the named branch below.
    chunk=""
    if [ "$bad" -eq 0 ]; then
      chunk="$(printf '%s' "$html" | grep -oE "${base_path}/_next/static/[^\"']+\.js" | sort -u | sed -n 1p)" || chunk=""
      if [ -z "$chunk" ]; then
        # Step 1 already confirmed HTTP 200 and followed any redirect, so an invalid runtime
        # configuration and an unfollowed redirect are no longer possible causes HERE; naming them
        # would send a future reader to the wrong place.
        echo "::error::${app}: ${base_path} rendered (HTTP 200) but no ${base_path}/_next/static/*.js URL appears in the page — check the page markup or the basePath wiring, not staging or runtime configuration." >&2
        ec=1; bad=1
      fi
    fi

    # Step 3: the chunk is served, with a body. When .next/static was never staged the file is
    # simply ABSENT from the served tree, so this is a straight 404 rather than a 200 with an empty
    # body, and `curl -fsS` fails outright — GUARDED for the same reason as step 2.
    bytes=""
    if [ "$bad" -eq 0 ]; then
      bytes="$(curl -fsS --max-time 30 "${origin}${chunk}" | wc -c | tr -d ' ')" || bytes=""
      if [ "${bytes:-0}" -lt 1 ]; then
        echo "::error::${app}: ${chunk} is not served (404 or empty body) — .next/static was not staged into the image; see the staging RUN block in ts/Dockerfile." >&2
        ec=1; bad=1
      fi
    fi

    # Step 4: no other zone's prefix serves it (SMA-799: each base path of the zone map except the
    # own one). SMA-513 acceptance criterion 3 has two
    # halves (SMA-670 spec § 4.4). Steps 2 to 4 of this smoke test prove the PER-IMAGE half
    # (SMA-513 spec D4): each zone emits its asset URLs under its own basePath and serves them
    # there. This step alone proves only that a basePath is in effect in this one container:
    # MEASURED on iam-console:dev, the real chunk also 404s under /zzz/… and with no prefix at all,
    # so any unknown prefix gives this result, and this step does not prove that the zones'
    # assets do not collide. The ONE-ORIGIN half is kind row R2
    # (ts/apps/iam-console/tests/cluster/phase-a/cross-zone.spec.ts): both zones hydrate through
    # one Traefik ingress.
    # GUARDED: `curl` without -f still exits non-zero on a connection failure or a timeout, and an
    # unguarded capture would abort the script before the named message.
    if [ "$bad" -eq 0 ]; then
      for other in $others; do
        code="$(curl -s -o /dev/null -w '%{http_code}' --max-time 30 \
          "${origin}${other}${chunk#"$base_path"}")" || code=""
        if [ -z "$code" ]; then
          echo "::error::${app}: the ${other} probe got no HTTP response at all (connection failure or timeout) — the basePath check could not be made." >&2
          ec=1
        elif [ "$code" != "404" ]; then
          echo "::error::${app}: ${other} also served the chunk (HTTP ${code}); the chunk is served outside ${base_path}, so no basePath is in effect." >&2
          ec=1
        else
          echo "  ${app}: serves ${chunk} (${bytes} bytes), 404 under ${other} (a basePath is in effect: the per-image half of AC 3; the one-origin half is kind row R2, cross-zone.spec.ts)"
        fi
      done
    fi

    # The identity checks do not depend on the chunk chain, so they run even when it failed.
    # `-o pid,uid`, not `-o user`: `user` is resolved through NSS, so on a Linux runner where uid
    # 65532 has a synthesized name this would print that name and false-negative a correct image.
    # This mirrors assert_uid above; docker requires `pid` in the format to correlate processes.
    if [ "$started" -eq 1 ]; then
      uid="$(docker top "$name" -o pid,uid 2>/dev/null | sed -n 2p | awk '{print $NF}')" || uid=""
      if [ "$uid" != "65532" ]; then
        echo "::error::${app} runs as uid ${uid:-<unreadable>}; the console images must run as 65532." >&2
        ec=1
      else
        echo "  ${app}: runs as uid 65532"
      fi
    else
      echo "::error::${app}: uid not checked — the container never started." >&2
    fi

    # Only 127 is the pass. MEASURED on this host (Docker 29.8.0): the probe exits 0 when a shell
    # exists (alpine:latest), 127 when the image has no /bin/sh (the distroless images under test),
    # and 125 when docker itself refuses before the entrypoint runs — a missing or unpullable
    # image. A bare `if … else` folds that 125 into the else branch and prints a GREEN
    # "no shell in the runtime image" row for an image that was never read, which is the shape
    # the uid check three lines above already avoids.
    sh_rc=0
    docker run --rm --entrypoint /bin/sh "$image" -c true >/dev/null 2>&1 || sh_rc=$?
    if [ "$sh_rc" -eq 0 ]; then
      echo "::error::${image} has a shell; the runtime base must stay distroless." >&2
      ec=1
    elif [ "$sh_rc" -eq 127 ]; then
      echo "  ${app}: no shell in the runtime image"
    else
      echo "::error::${app}: shell absence NOT checked — docker exited ${sh_rc} on ${image} before reaching an entrypoint, so the image is missing or unreadable and nothing was proved about the runtime base." >&2
      ec=1
    fi

    # SMA-670: image-only rows. They need only the image, so they run whether or not the
    # container started. ci/images/console-selftest.sh pins each call line, `|| ec=1` included.
    console_node_version_row "$app" "$image" || ec=1
    console_image_config_row "$app" "$image" || ec=1

    # Spec § 5.5 assertion 4 — staged-tree parity (console_staged_parity_row, SMA-671). The mode
    # comes from this function's --parity= word.
    console_staged_parity_row "$app" "$image" "$parity" || ec=1
  done

  rm -rf "$work"
  console_smoke_cleanup
  if [ "$ec" -ne 0 ]; then return 1; fi
  echo "== CONSOLE SMOKE OK =="
}

# --- rehearse (SMA-658 spec § 8) -----------------------------------------------------------------
# Runs the publish sequence of the future release path against two LOCAL registries: A stands in
# for GHCR and B for Docker Hub. It needs no credential, so images.yml runs it on a pull request.
# It proves the parts that do not need OIDC or a secret: push by digest, the index, the
# digest-preserving copy, the D10 adoption rule, the conflict refusal and the floating-tag rule.
# The decisions come from release_decision.py, so PR 2 runs the SAME decision code; the registry
# commands here are a copy of PR 2's sequence, which is the residual (spec § 7.1 wants them
# literal in release.yml).
REH_A_NAME="rehearse-a-${RUN_ID}"
REH_B_NAME="rehearse-b-${RUN_ID}"
REH_TMP=""

rehearse_cleanup() {
  docker rm -f "$REH_A_NAME" "$REH_B_NAME" >/dev/null 2>&1 || true
  if [ -n "$REH_TMP" ]; then rm -rf "$REH_TMP"; fi
}

rh_fail() {
  echo "::error::rehearse: $*" >&2
  return 1
}

# Starts a registry:2 on a free localhost port and prints `localhost:<port>`. `localhost`, not
# 127.0.0.1, because crane and buildx both treat a `localhost` registry as plain HTTP.
start_registry() {
  local name="$1" hostport port i
  docker run -d --name "$name" -p 127.0.0.1::5000 "$REGISTRY_2_DIGEST" >/dev/null
  hostport="$(docker port "$name" 5000/tcp | sed -n 1p)"
  port="${hostport##*:}"
  for i in $(seq 1 30); do
    if crane catalog --insecure "localhost:${port}" >/dev/null 2>&1; then
      echo "localhost:${port}"
      return 0
    fi
    sleep 1
  done
  rh_fail "registry ${name} never answered on localhost:${port} (${i}s)"
}

# The digest that `$1:$2` resolves to, or `none` when the tag does not exist. Any OTHER failure
# (a network error, a registry 5xx, auth) is fatal: reading it as "absent" would let a real
# release push a second digest under a published version (spec D10). PR 2 keeps this rule.
tag_digest() {
  local ref="$1:$2" out rc=0
  out="$(crane digest --insecure "$ref" 2>&1)" || rc=$?
  if [ "$rc" -eq 0 ]; then
    printf '%s\n' "$out"
    return 0
  fi
  case "$out" in
    *MANIFEST_UNKNOWN*|*NAME_UNKNOWN*) echo "none" ;;
    *) rh_fail "cannot read ${ref}: ${out}" ;;
  esac
}

expect_kv() {
  local got
  got="$(kv "$1" "$2")"
  [ "$got" = "$3" ] || rh_fail "expected $2=$3, got $2=${got:-<empty>}"
}

expect_tag() {
  local got
  got="$(tag_digest "$1" "$2")"
  [ "$got" = "$3" ] || rh_fail "$1:$2 is ${got}, expected $3"
}

rehearse() {
  if [ "$#" -lt 1 ]; then
    echo "usage: ci/images/run.sh rehearse <archive.oci.tar>..." >&2
    return 1
  fi
  if ! command -v crane >/dev/null 2>&1; then
    echo "::error::crane is not on PATH; run 'proto install crane'" >&2
    return 2
  fi
  trap rehearse_cleanup EXIT
  REH_TMP="$(mktemp -d "${TMPDIR:-/tmp}/paigasus-rehearse.XXXXXX")"
  local a b repo_a repo_b archive digests manifest platform arch refs first index index2 rebuilt ga gb out rc r t
  refs=()
  a="$(start_registry "$REH_A_NAME")"
  b="$(start_registry "$REH_B_NAME")"
  repo_a="${a}/paigasus-rehearse"
  repo_b="${b}/paigasus-rehearse"

  echo "== rehearse: push each platform to A and keep its digest =="
  for archive in "$@"; do
    digests="$(decide oci-digests "$archive")"
    manifest="$(kv "$digests" manifest)"
    platform="$(kv "$digests" platform)"
    arch="${platform#*/}"
    mkdir -p "$REH_TMP/$arch"
    tar -xf "$archive" -C "$REH_TMP/$arch"
    crane push --insecure "$REH_TMP/$arch" "${repo_a}:${REVISION}-${arch}" >/dev/null
    expect_tag "$repo_a" "${REVISION}-${arch}" "$manifest"
    refs+=("${repo_a}@${manifest}")
    echo "  ${arch}: ${manifest}"
  done
  first="${refs[0]#*@}"
  docker buildx imagetools create --tag "${repo_a}:${REVISION}" "${refs[@]}"
  index="$(tag_digest "$repo_a" "$REVISION")"
  echo "  index: ${index}"

  echo "== case 1: nothing published -> push-new, copy to B, tag both =="
  ga="$(tag_digest "$repo_a" 0.1.0)"
  gb="$(tag_digest "$repo_b" 0.1.0)"
  out="$(decide adopt --new-digest "$index" --ghcr "$ga" --dockerhub "$gb" --git-tag absent)"
  expect_kv "$out" action push-new
  docker buildx imagetools create --tag "${repo_b}:${REVISION}" "${repo_a}@${index}"
  expect_tag "$repo_b" "$REVISION" "$index"
  : > "$REH_TMP/tags"
  out="$(decide floating --service gateway --version 0.1.0 --tags-file "$REH_TMP/tags")"
  expect_kv "$out" move true
  for r in "$repo_a" "$repo_b"; do
    crane tag --insecure "${r}@${index}" 0.1.0
    crane tag --insecure "${r}@${index}" "$(kv "$out" minor_tag)"
    crane tag --insecure "${r}@${index}" latest
    for t in 0.1.0 0.1 latest; do expect_tag "$r" "$t" "$index"; done
  done

  echo "== case 2: a rebuild of a published version -> adopt the first digest, overwrite nothing =="
  crane mutate --insecure "${repo_a}@${first}" --label org.opencontainers.image.description=rehearsal-rebuild -t "${repo_a}:rebuild" >/dev/null
  rebuilt="$(tag_digest "$repo_a" rebuild)"
  [ "$rebuilt" != "$first" ] || rh_fail "the rebuild kept the first digest; the case proves nothing"
  docker buildx imagetools create --tag "${repo_a}:rebuild-index" "${repo_a}@${rebuilt}"
  index2="$(tag_digest "$repo_a" rebuild-index)"
  ga="$(tag_digest "$repo_a" 0.1.0)"
  gb="$(tag_digest "$repo_b" 0.1.0)"
  out="$(decide adopt --new-digest "$index2" --ghcr "$ga" --dockerhub "$gb" --git-tag absent)"
  expect_kv "$out" action adopt
  expect_kv "$out" digest "$index"
  expect_kv "$out" copy_to none
  # A real "overwrite nothing" claim needs a write that COULD have happened. Gate a tag move to
  # the rebuild's index behind the same condition PR 2 will use, so a branch that pushed
  # unconditionally would move the tag to $index2 and the assertion below would catch it.
  if [ "$(kv "$out" action)" = push-new ]; then
    for r in "$repo_a" "$repo_b"; do crane tag --insecure "${r}@${index2}" 0.1.0; done
  fi
  expect_tag "$repo_a" 0.1.0 "$index"
  expect_tag "$repo_b" 0.1.0 "$index"

  echo "== case 3: only A holds the version -> adopt A's digest and copy it to B =="
  crane tag --insecure "${repo_a}@${index2}" 0.1.1
  ga="$(tag_digest "$repo_a" 0.1.1)"
  gb="$(tag_digest "$repo_b" 0.1.1)"
  out="$(decide adopt --new-digest "$index" --ghcr "$ga" --dockerhub "$gb" --git-tag absent)"
  expect_kv "$out" action adopt
  expect_kv "$out" digest "$index2"
  expect_kv "$out" copy_to dockerhub
  docker buildx imagetools create --tag "${repo_b}:0.1.1" "${repo_a}@${index2}"
  expect_tag "$repo_b" 0.1.1 "$index2"

  echo "== case 4: the registries disagree -> refuse (exit 3) =="
  crane tag --insecure "${repo_a}@${index}" 0.1.2
  docker buildx imagetools create --tag "${repo_b}:0.1.2" "${repo_a}@${index2}"
  ga="$(tag_digest "$repo_a" 0.1.2)"
  gb="$(tag_digest "$repo_b" 0.1.2)"
  rc=0
  out="$(decide adopt --new-digest "$index" --ghcr "$ga" --dockerhub "$gb" --git-tag absent)" || rc=$?
  [ "$rc" -eq 3 ] || rh_fail "a digest conflict must exit 3, got ${rc}"
  expect_kv "$out" action conflict

  echo "== case 5: an older version than a released one -> the floating tags hold =="
  printf 'abc123\trefs/tags/paigasus-gateway-v0.2.0\n' > "$REH_TMP/tags"
  out="$(decide floating --service gateway --version 0.1.1 --tags-file "$REH_TMP/tags")"
  expect_kv "$out" move false
  # Same reasoning as case 2: gate the case-1 tag-move loop behind the real condition, using
  # $index2 (already known to differ from $index) as the would-be new value, so a branch that
  # moved the tags unconditionally would be caught below.
  if [ "$(kv "$out" move)" = true ]; then
    for r in "$repo_a" "$repo_b"; do
      crane tag --insecure "${r}@${index2}" 0.1.1
      crane tag --insecure "${r}@${index2}" "$(kv "$out" minor_tag)"
      crane tag --insecure "${r}@${index2}" latest
    done
  fi
  expect_tag "$repo_a" latest "$index"
  expect_tag "$repo_b" latest "$index"

  echo "REHEARSE OK"
}

# One usage string for both the missing-command case and the unknown-command case below, so the
# two never drift apart. Lists every command the case block accepts, in the order it accepts them.
USAGE="usage: ci/images/run.sh build [iam|gateway|agent-host|egress-proxy] | ci/images/run.sh build-oci <iam|gateway|agent-host|iam-console|gateway-console|agents-console> <outdir> | ci/images/run.sh load-oci <archive> <image-name> | ci/images/run.sh smoke [iam|gateway|agent-host|egress-proxy]... | ci/images/run.sh smoke <iam-console|gateway-console|agents-console>... | ci/images/run.sh all | ci/images/run.sh rehearse <archive.oci.tar>... | ci/images/run.sh smoke agent-host-sandbox | ci/images/run.sh build-sandbox-rootfs [--target test] | ci/images/run.sh export-sandbox-rootfs <tag> <dir> | ci/images/run.sh smoke-sandbox-rootfs | ci/images/run.sh chisel-self-test | ci/images/run.sh build-console [iam|gateway|agents] | ci/images/run.sh all-consoles | ci/images/run.sh context-check"
cmd="${1:?$USAGE}"
target="${2:-}"
services=("iam" "gateway")
[ -n "$target" ] && services=("$target")
console_services=("iam" "gateway" "agents")
[ -n "$target" ] && console_services=("$target")

# `smoke` with no argument smokes both images, gateway first (the old behaviour). With service
# arguments it smokes exactly those; assert_fresh (above) is what stops a stale image from being
# tested. `all` still takes no argument: it builds with --load and smokes both.
case "$cmd" in
  build) assert_pins; for s in "${services[@]}"; do build_one "$s"; done ;;
  smoke)
    shift
    if [ "$#" -eq 0 ]; then smoke gateway iam; exit 0; fi
    # SMA-688. A console key smokes the RELEASE archive's image, paigasus-<key>:dev: the name that
    # images.yml and release.yml give it with load-oci. Service keys and console keys run two
    # different suites with two different EXIT traps, so one call takes one kind only.
    # SMA-921 (F18): the sidecar is not a release key, so kind_for_key does not know it. It routes
    # to the cargo smoke here, before kind_for_key, and stays out of kind_for_key on purpose:
    # build-oci must keep refusing it.
    smoke_kind="$(smoke_kind_for_key "$1")"
    for k in "$@"; do
      k_kind="$(smoke_kind_for_key "$k")"
      if [ "$k_kind" != "$smoke_kind" ]; then
        echo "usage: ci/images/run.sh smoke takes service keys or console keys, not both: $*" >&2
        exit 1
      fi
    done
    if [ "$smoke_kind" = cargo ]; then smoke "$@"; exit 0; fi
    # SMA-675 Q5 and SMA-671: only the console branch reads the two switches; a cargo smoke ignores them.
    kc_flag="$(kernel_control_flag)" || exit 1
    pr_flag="$(parity_required_flag)" || exit 1
    smoke_keys=("$@")
    set --
    for k in "${smoke_keys[@]}"; do
      k_zone="$(zone_for_key "$k")"
      set -- "$@" "${k_zone}=paigasus-${k}:dev"
    done
    smoke_consoles "$kc_flag" "$pr_flag" "$@"
    ;;
  all)
    if [ -n "$target" ]; then
      echo "usage: ci/images/run.sh all takes no service argument — it builds and smokes both images; use 'build [iam|gateway]' to build one" >&2
      exit 1
    fi
    assert_pins
    for s in "${services[@]}"; do build_one "$s"; done
    smoke gateway iam
    ;;
  build-oci)
    if [ -z "$target" ] || [ -z "${3:-}" ]; then
      echo "usage: ci/images/run.sh build-oci <iam|gateway|agent-host|iam-console|gateway-console|agents-console> <outdir>" >&2
      exit 1
    fi
    # SMA-688: the pins of the key's own Dockerfile. assert_pins reads rs/Dockerfile and the
    # chisel release; assert_console_pins reads ts/Dockerfile. An unknown key stops here.
    oci_kind="$(kind_for_key "$target")"
    if [ "$oci_kind" = npm ]; then assert_console_pins; else assert_pins; fi
    build_oci "$target" "$3"
    ;;
  load-oci)
    if [ -z "$target" ] || [ -z "${3:-}" ]; then
      echo "usage: ci/images/run.sh load-oci <archive> <image-name>" >&2
      exit 1
    fi
    load_oci "$target" "$3"
    ;;
  rehearse) shift; rehearse "$@" ;;
  chisel-self-test) chisel_self_test ;;
  # SMA-925: the root file system of the Bash tool sandbox (images/agent-sandbox/Dockerfile).
  build-sandbox-rootfs) shift; build_sandbox_rootfs "$@" ;;
  export-sandbox-rootfs)
    if [ -z "$target" ] || [ -z "${3:-}" ]; then
      echo "usage: ci/images/run.sh export-sandbox-rootfs <tag> <dir>" >&2
      exit 1
    fi
    export_sandbox_rootfs "$target" "$3"
    ;;
  smoke-sandbox-rootfs) smoke_sandbox_rootfs ;;
  build-console)
    assert_console_pins
    for s in "${console_services[@]}"; do build_console_one "$s"; done
    ;;
  all-consoles)
    if [ -n "$target" ]; then
      echo "usage: ci/images/run.sh all-consoles takes no service argument — use 'build-console [iam|gateway|agents]' to build one" >&2
      exit 1
    fi
    # SMA-675 Q5 and SMA-671: read first, so a bad value stops before the build.
    kc_flag="$(kernel_control_flag)" || exit 1
    pr_flag="$(parity_required_flag)" || exit 1
    assert_console_pins
    for s in "${console_services[@]}"; do build_console_one "$s"; done
    # The zone list is passed, not restated inside smoke_consoles, so the build loop and the smoke
    # loop cannot disagree about which zones this run covers. SMA-688: each zone is passed with
    # the image it smokes, <app>:dev, the name build_console_one gives it.
    set --
    for s in "${console_services[@]}"; do
      s_app="$(app_for "$s")"
      set -- "$@" "${s}=${s_app}:dev"
    done
    smoke_consoles "$kc_flag" "$pr_flag" "$@"
    ;;
  context-check)
    # SMA-671: images.yml runs this after the host build of the consoles.
    if [ -n "$target" ]; then
      echo "usage: ci/images/run.sh context-check takes no argument" >&2
      exit 1
    fi
    docker_context_leaks
    ;;
  *)
    echo "unknown command: $cmd" >&2
    echo "$USAGE" >&2
    exit 1
    ;;
esac
