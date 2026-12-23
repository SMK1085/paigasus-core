# SPDX-License-Identifier: Apache-2.0
#
# SMA-925 (spec 5.9, D9): the root file system of the Bash tool sandbox.
#
# The agent host does not run this image. It reads the file system of this image from
# `[sandbox] rootfs_dir`, read-only. This image has no release chain.
#
# Pins. The base digest is the index digest of debian:bookworm-slim on 2026-12-17. The apt
# sources use the snapshot date 20261214T000000Z, so the packages are the same on each build.
# To update the pins, change the digest and the date together.

# Global ARG: both stages use the same pins.
ARG DEBIAN_DIGEST=sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e

FROM debian:bookworm-slim@${DEBIAN_DIGEST} AS base
# Snapshot sources. The image has no secret and no signing key of its own, so the snapshot
# release files are old and Check-Valid-Until is off.
RUN set -eu; \
    rm -f /etc/apt/sources.list /etc/apt/sources.list.d/*; \
    printf '%s\n' \
      'deb http://snapshot.debian.org/archive/debian/20261214T000000Z bookworm main' \
      'deb http://snapshot.debian.org/archive/debian-security/20261214T000000Z bookworm-security main' \
      > /etc/apt/sources.list; \
    printf '%s\n' 'Acquire::Check-Valid-Until "false";' > /etc/apt/apt.conf.d/99snapshot; \
    apt-get update; \
    apt-get install -y --no-install-recommends bash coreutils curl git ca-certificates; \
    rm -rf /var/lib/apt/lists/*
# The mount points and the bind destinations. Helikon needs each of them in the root file system.
# /etc/paigasus/ca-bundle.pem is an empty regular file: the sandbox binds the run bundle over it.
# /etc/ssl/certs/ca-certificates.crt comes from the ca-certificates package.
RUN set -eu; \
    mkdir -p /workspace /tmp /dev /proc /etc/paigasus; \
    : > /etc/paigasus/ca-bundle.pem; \
    chmod 0644 /etc/paigasus/ca-bundle.pem

FROM debian:bookworm-slim@${DEBIAN_DIGEST} AS hostile-build
RUN set -eu; \
    rm -f /etc/apt/sources.list /etc/apt/sources.list.d/*; \
    printf '%s\n' \
      'deb http://snapshot.debian.org/archive/debian/20261214T000000Z bookworm main' \
      'deb http://snapshot.debian.org/archive/debian-security/20261214T000000Z bookworm-security main' \
      > /etc/apt/sources.list; \
    printf '%s\n' 'Acquire::Check-Valid-Until "false";' > /etc/apt/apt.conf.d/99snapshot; \
    apt-get update; \
    apt-get install -y --no-install-recommends gcc libc6-dev; \
    rm -rf /var/lib/apt/lists/*
# `helper` is a named build context: ci/sandbox-e2e.
COPY --from=helper hostile.c /src/hostile.c
RUN mkdir -p /out && gcc -O2 -static -o /out/paigasus-hostile /src/hostile.c

# The test image: the root file system plus the hostile helper (Task 14).
FROM base AS test
COPY --from=hostile-build /out/paigasus-hostile /usr/local/bin/paigasus-hostile

# The default target is the release root file system.
FROM base

# Scratch change to measure the parallel CI jobs. Do not merge.
