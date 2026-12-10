#!/usr/bin/env bash
#
# Builds the air-gapped installation bundle on a machine WITH internet access.
#
#   ./deploy/airgap/build-bundle.sh                 # binary bundle
#   ./deploy/airgap/build-bundle.sh --with-compose  # + docker-compose.yml and
#                                                   #   compose.env.example
#   ./deploy/airgap/build-bundle.sh --with-docker   # + the saved Docker image
#                                                   #   (implies --with-compose)
#   ./deploy/airgap/build-bundle.sh --check         # only check the toolchain
#
# Needs Node.js ^20.19 / ^22.12 / >=24 (what Vite requires), the Rust
# toolchain named by `rust-version` in Cargo.toml (install it with rustup;
# distribution packages are usually too old for Cargo.lock v4), and for
# --with-docker a Docker daemon with BuildKit (the docker-buildx-plugin).
# All of this is checked before anything is built.
#
# Output: dist/aieyes-dashboard-airgap-<version>-<arch>.tar.gz plus a .sha256
# file next to it. Carry both into the air-gapped network, then follow
# README.md inside the bundle (or docs/guides/airgap-deployment.md).
#
# The binary links glibc dynamically. Build on the same distribution release
# as the target servers, or an older one, so its glibc is not newer than
# theirs. NVML is loaded at run time from the NVIDIA driver, so the build
# machine needs no GPU.

set -euo pipefail

PROJECT_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
WITH_DOCKER=0
WITH_COMPOSE=0
CHECK_ONLY=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --with-docker)
            WITH_DOCKER=1
            WITH_COMPOSE=1
            shift
            ;;
        --with-compose)
            WITH_COMPOSE=1
            shift
            ;;
        --check)
            CHECK_ONLY=1
            shift
            ;;
        -h|--help)
            sed -n '2,25p' "$0"
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            exit 2
            ;;
    esac
done

cd "$PROJECT_ROOT"

# ---------------------------------------------------------------- preflight
# Every check runs before the first build step, and all problems are reported
# together, so a build machine is fixed in one pass instead of failing deep in
# npm, cargo or docker output.

PROBLEMS=()

problem() {
    PROBLEMS+=("$1")
}

# Prints the first X.Y.Z found in its argument (or nothing).
semver_of() {
    grep -oE '[0-9]+\.[0-9]+\.[0-9]+' <<<"$1" | head -n1
}

# version_ge A B: true when version A >= B (each "X.Y" or "X.Y.Z").
version_ge() {
    local -a a b
    local i
    IFS=. read -ra a <<<"$1"
    IFS=. read -ra b <<<"$2"
    for i in 0 1 2; do
        local x=${a[i]:-0} y=${b[i]:-0}
        ((10#$x > 10#$y)) && return 0
        ((10#$x < 10#$y)) && return 1
    done
    return 0
}

# Vite's own `engines` range: ^20.19.0 || ^22.12.0 || >=24.
node_supported() {
    local major minor
    IFS=. read -r major minor _ <<<"$1"
    if ((major >= 24)); then return 0; fi
    if ((major == 22 && minor >= 12)); then return 0; fi
    if ((major == 20 && minor >= 19)); then return 0; fi
    return 1
}

NODE_FIX="Install Node.js 24 LTS with nvm (https://github.com/nvm-sh/nvm: \`nvm install 24\`) or from NodeSource (https://github.com/nodesource/distributions). Ubuntu's apt \`nodejs\` is too old."
RUST_FIX="Install Rust with rustup (https://rustup.rs: \`curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh\`, then \`rustup update stable\`) and make sure ~/.cargo/bin comes first on PATH. Remove apt's \`cargo\`/\`rustc\` if they shadow it."

check_node() {
    if ! command -v node >/dev/null 2>&1 || ! command -v npm >/dev/null 2>&1; then
        problem "Node.js: not found (need ^20.19, ^22.12 or >=24, with npm). $NODE_FIX"
        return
    fi
    local raw ver
    raw="$(node --version 2>/dev/null || true)"
    ver="$(semver_of "$raw")"
    if [[ -z $ver ]] || ! node_supported "$ver"; then
        problem "Node.js: found ${raw:-unknown}, need ^20.19, ^22.12 or >=24 (Vite's requirement). $NODE_FIX"
    fi
}

check_rust() {
    local need
    need="$(sed -n 's/^rust-version = "\(.*\)"/\1/p' Cargo.toml | head -n1)"
    need="${need:-1.78}" # 1.78 is the first cargo that reads Cargo.lock v4
    local tool raw ver
    for tool in cargo rustc; do
        if ! command -v "$tool" >/dev/null 2>&1; then
            problem "Rust: \`$tool\` not found (need >= $need). $RUST_FIX"
            continue
        fi
        raw="$("$tool" --version 2>/dev/null || true)"
        ver="$(semver_of "$raw")"
        if [[ -z $ver ]] || ! version_ge "$ver" "$need"; then
            problem "Rust: found ${raw:-unknown $tool} at $(command -v "$tool"), need >= $need (rust-version in Cargo.toml). $RUST_FIX"
        fi
    done
}

check_docker() {
    if ! command -v docker >/dev/null 2>&1; then
        problem "Docker (--with-docker): \`docker\` not found. Install Docker Engine with docker-buildx-plugin (https://docs.docker.com/engine/install/), or build with --with-compose instead and pull the image on a connected machine."
        return
    fi
    if ! docker info >/dev/null 2>&1; then
        problem "Docker (--with-docker): cannot reach the Docker daemon (\`docker info\` failed). Start it (\`sudo systemctl start docker\`) and make sure this user may use it (\`sudo usermod -aG docker \$USER\`, then log in again)."
        return
    fi
    if ! docker buildx version >/dev/null 2>&1; then
        problem "Docker (--with-docker): BuildKit is not available (\`docker buildx version\` failed; found $(docker --version 2>/dev/null || echo 'docker')). The Dockerfile needs it for \`COPY --chmod\`. Install it: \`sudo apt-get install docker-buildx-plugin\` (Docker's apt repository, https://docs.docker.com/engine/install/ubuntu/). Or run with --with-compose instead of --with-docker."
    fi
}

for tool in sha256sum tar gzip; do
    command -v "$tool" >/dev/null 2>&1 || problem "\`$tool\` is required but not on PATH."
done
check_node
check_rust
if [[ $WITH_DOCKER -eq 1 ]]; then
    check_docker
fi

if [[ ${#PROBLEMS[@]} -gt 0 ]]; then
    {
        echo "error: the build machine is not ready; nothing was built."
        echo
        for p in "${PROBLEMS[@]}"; do
            echo "  * $p"
            echo
        done
        echo "See \"1. Build the bundle\" in docs/guides/airgap-deployment.md."
    } >&2
    exit 1
fi

echo "==> Preflight OK: node $(node --version), $(cargo --version)"
if [[ $CHECK_ONLY -eq 1 ]]; then
    exit 0
fi

# -------------------------------------------------------------------- build

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)"
ARCH="$(uname -m)"
NAME="aieyes-dashboard-airgap-${VERSION}-${ARCH}"
OUT="$PROJECT_ROOT/dist"

# Everything is assembled in a private work directory under dist/ and moved
# into place only after the whole build succeeded, so a failed run never
# leaves a partial bundle that looks finished.
mkdir -p "$OUT"
WORK="$(mktemp -d "$OUT/.build-${NAME}.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
STAGE="$WORK/$NAME"

echo "==> Building frontend"
(cd frontend && npm ci && npm run build)

echo "==> Building release binary"
cargo build --release --locked

mkdir -p "$STAGE/docs"
install -m 0755 target/release/aieyes-dashboard "$STAGE/aieyes-dashboard"
install -m 0644 deploy/host/config.env.example "$STAGE/config.env.example"
install -m 0644 deploy/airgap/README.md "$STAGE/README.md"
install -m 0644 docs/guides/airgap-deployment.md "$STAGE/docs/"
install -m 0644 docs/guides/airgap-load-testing.md "$STAGE/docs/"
install -m 0644 docs/guides/agent-hierarchy.md "$STAGE/docs/"

if [[ $WITH_DOCKER -eq 1 ]]; then
    echo "==> Building and saving the Docker image"
    DOCKER_BUILDKIT=1 docker build -f deploy/docker/Dockerfile -t "aieyes-dashboard:${VERSION}" .
    docker save "aieyes-dashboard:${VERSION}" | gzip > "$STAGE/aieyes-dashboard-image-${VERSION}.tar.gz"
fi

if [[ $WITH_COMPOSE -eq 1 ]]; then
    echo "==> Adding the Docker Compose file"
    install -m 0644 deploy/airgap/docker-compose.yml "$STAGE/docker-compose.yml"
    sed "s/__VERSION__/${VERSION}/" deploy/airgap/compose.env.example > "$STAGE/compose.env.example"
    chmod 0644 "$STAGE/compose.env.example"
fi

echo "==> Checksums"
# shellcheck disable=SC2094 # SHA256SUMS is excluded from the list it is written from
(cd "$STAGE" && find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 sha256sum > SHA256SUMS)

tar -C "$WORK" -czf "$WORK/$NAME.tar.gz" "$NAME"
(cd "$WORK" && sha256sum "$NAME.tar.gz" > "$NAME.tar.gz.sha256")
"$STAGE/aieyes-dashboard" --version >/dev/null

# Success: replace any earlier bundle of this version.
rm -rf "${OUT:?}/$NAME" "$OUT/$NAME.tar.gz" "$OUT/$NAME.tar.gz.sha256"
mv "$WORK/$NAME" "$WORK/$NAME.tar.gz" "$WORK/$NAME.tar.gz.sha256" "$OUT/"

echo
echo "Bundle:   $OUT/$NAME.tar.gz"
echo "Checksum: $OUT/$NAME.tar.gz.sha256"
"$OUT/$NAME/aieyes-dashboard" --version
