#!/usr/bin/env bash
#
# Tests for build-bundle.sh's preflight and its "no partial dist/" guarantee.
# Runs the script in a throw-away copy of the repository with fake node, npm,
# cargo, rustc and docker first on PATH, so it needs no toolchain and builds
# nothing real.
#
#   ./deploy/airgap/test-build-bundle.sh

set -euo pipefail

REPO="$(cd "$(dirname "$0")/../.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

FAILS=0
pass() { echo "ok   - $1"; }
fail() {
    echo "FAIL - $1" >&2
    FAILS=$((FAILS + 1))
}

RUST_NEED="$(sed -n 's/^rust-version = "\(.*\)"/\1/p' "$REPO/Cargo.toml" | head -n1)"

# A minimal project tree: just what build-bundle.sh reads or installs.
new_tree() {
    local root="$TMP/tree-$1"
    mkdir -p "$root/deploy/airgap" "$root/deploy/host" "$root/docs/guides" "$root/frontend"
    cp "$REPO/deploy/airgap/build-bundle.sh" "$root/deploy/airgap/"
    cp "$REPO/Cargo.toml" "$root/"
    for f in deploy/host/config.env.example deploy/airgap/README.md \
        deploy/airgap/docker-compose.yml deploy/airgap/compose.env.example \
        docs/guides/airgap-deployment.md docs/guides/airgap-load-testing.md \
        docs/guides/agent-hierarchy.md; do
        cp "$REPO/$f" "$root/$f"
    done
    echo "$root"
}

# Fake tools. Versions and failures come from FAKE_* variables.
BIN="$TMP/bin"
mkdir -p "$BIN"
cat >"$BIN/node" <<'EOF'
#!/usr/bin/env bash
echo "${FAKE_NODE:-v24.11.0}"
EOF
cat >"$BIN/npm" <<'EOF'
#!/usr/bin/env bash
exit 0
EOF
cat >"$BIN/rustc" <<'EOF'
#!/usr/bin/env bash
echo "rustc ${FAKE_RUST} (fake 2026-01-01)"
EOF
cat >"$BIN/cargo" <<'EOF'
#!/usr/bin/env bash
if [[ ${1:-} == --version ]]; then
    echo "cargo ${FAKE_RUST} (fake 2026-01-01)"
    exit 0
fi
mkdir -p target/release
printf '#!/bin/sh\necho "aieyes-dashboard fake"\n' >target/release/aieyes-dashboard
chmod +x target/release/aieyes-dashboard
EOF
cat >"$BIN/docker" <<'EOF'
#!/usr/bin/env bash
case "${1:-}" in
    --version) echo "Docker version 99.0.0, build fake" ;;
    info) [[ ${FAKE_DOCKER_DAEMON:-1} == 1 ]] ;;
    buildx) [[ ${FAKE_BUILDX:-1} == 1 ]] ;;
    build)
        echo "DOCKER_BUILDKIT=${DOCKER_BUILDKIT:-unset}" >>"$FAKE_DOCKER_LOG"
        [[ ${FAKE_DOCKER_BUILD_OK:-1} == 1 ]]
        ;;
    save) echo "fake image" ;;
esac
EOF
chmod +x "$BIN"/*

# run <name> <args...>: runs the script in a fresh tree, keeps output and status.
run() {
    local name="$1"
    shift
    ROOT="$(new_tree "$name")"
    OUTPUT="$TMP/$name.out"
    set +e
    env PATH="$BIN:$PATH" FAKE_RUST="${FAKE_RUST:-$RUST_NEED.0}" \
        FAKE_DOCKER_LOG="$TMP/$name.docker" \
        "$ROOT/deploy/airgap/build-bundle.sh" "$@" >"$OUTPUT" 2>&1
    STATUS=$?
    set -e
}

expect_status() {
    if [[ $STATUS -eq $2 ]]; then pass "$1: exit $2"; else
        fail "$1: exit $STATUS, want $2"
        cat "$OUTPUT" >&2
    fi
}
expect_output() {
    if grep -qF -- "$2" "$OUTPUT"; then pass "$1: says '$2'"; else
        fail "$1: output lacks '$2'"
        cat "$OUTPUT" >&2
    fi
}
expect_no_bundle() {
    if compgen -G "$ROOT/dist/aieyes-dashboard-airgap-*" >/dev/null ||
        compgen -G "$ROOT/dist/.build-*" >/dev/null; then
        fail "$1: left files in dist/: $(ls -A "$ROOT/dist")"
    else
        pass "$1: dist/ has no partial bundle"
    fi
}

# --- Node -----------------------------------------------------------------
for v in v20.19.0 v22.12.0 v24.0.0 v25.2.1; do
    FAKE_NODE=$v run "node-$v" --check
    expect_status "node $v accepted" 0
done
for v in v12.22.9 v18.20.4 v20.18.1 v21.7.3 v22.11.0 v23.11.0; do
    FAKE_NODE=$v run "node-$v" --check
    expect_status "node $v rejected" 1
    expect_output "node $v rejected" "found $v, need ^20.19, ^22.12 or >=24"
    expect_output "node $v rejected" "nvm install 24"
done

# --- Rust -----------------------------------------------------------------
FAKE_RUST=1.75.0 run rust-old --check
expect_status "cargo 1.75 rejected" 1
expect_output "cargo 1.75 rejected" "need >= $RUST_NEED (rust-version in Cargo.toml)"
expect_output "cargo 1.75 rejected" "rustup"

# Old node and old cargo are reported in one run.
FAKE_NODE=v12.22.9 FAKE_RUST=1.75.0 run both-old --check
expect_status "node + cargo both old" 1
expect_output "node + cargo both old" "Node.js: found v12.22.9"
expect_output "node + cargo both old" "Rust: found cargo 1.75.0"
expect_output "node + cargo both old" "nothing was built"

# --- Docker ---------------------------------------------------------------
FAKE_BUILDX=0 run no-buildx --check
expect_status "no BuildKit, without --with-docker" 0

FAKE_BUILDX=0 run no-buildx-docker --check --with-docker
expect_status "no BuildKit, --with-docker" 1
expect_output "no BuildKit, --with-docker" "docker-buildx-plugin"
expect_output "no BuildKit, --with-docker" "--with-compose instead"

FAKE_DOCKER_DAEMON=0 run no-daemon --check --with-docker
expect_status "no Docker daemon" 1
expect_output "no Docker daemon" "cannot reach the Docker daemon"

# --- Full runs ------------------------------------------------------------
run full --with-compose
expect_status "full build" 0
for f in aieyes-dashboard config.env.example docker-compose.yml SHA256SUMS; do
    if compgen -G "$ROOT/dist/aieyes-dashboard-airgap-*/$f" >/dev/null; then
        pass "full build: bundle has $f"
    else
        fail "full build: bundle lacks $f"
    fi
done
if compgen -G "$ROOT/dist/aieyes-dashboard-airgap-*.tar.gz.sha256" >/dev/null &&
    ! compgen -G "$ROOT/dist/.build-*" >/dev/null; then
    pass "full build: tar.gz + sha256, no work dir left"
else
    fail "full build: dist/ is $(ls -A "$ROOT/dist")"
fi

run docker-ok --with-docker
expect_status "build with --with-docker" 0
if grep -qx "DOCKER_BUILDKIT=1" "$TMP/docker-ok.docker"; then
    pass "docker build runs with DOCKER_BUILDKIT=1"
else
    fail "docker build ran with $(cat "$TMP/docker-ok.docker")"
fi

FAKE_DOCKER_BUILD_OK=0 run docker-fails --with-docker
expect_status "docker build fails mid-run" 1
expect_no_bundle "docker build fails mid-run"

echo
if [[ $FAILS -gt 0 ]]; then
    echo "$FAILS check(s) failed" >&2
    exit 1
fi
echo "all checks passed"
