#!/usr/bin/env bash
#
# Builds the air-gapped installation bundle on a machine WITH internet access.
#
#   ./deploy/airgap/build-bundle.sh                 # binary bundle
#   ./deploy/airgap/build-bundle.sh --with-compose  # + docker-compose.yml and
#                                                   #   compose.env.example
#   ./deploy/airgap/build-bundle.sh --with-docker   # + the saved Docker image
#                                                   #   (implies --with-compose)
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
        -h|--help)
            sed -n '2,18p' "$0"
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            exit 2
            ;;
    esac
done

require() {
    command -v "$1" >/dev/null 2>&1 || {
        echo "error: \`$1\` is required but not on PATH" >&2
        exit 1
    }
}

require cargo
require npm
require sha256sum
require tar

cd "$PROJECT_ROOT"

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)"
ARCH="$(uname -m)"
NAME="aieyes-dashboard-airgap-${VERSION}-${ARCH}"
OUT="$PROJECT_ROOT/dist"
STAGE="$OUT/$NAME"

echo "==> Building frontend"
(cd frontend && npm ci && npm run build)

echo "==> Building release binary"
cargo build --release --locked

rm -rf "$STAGE"
mkdir -p "$STAGE/docs"
install -m 0755 target/release/aieyes-dashboard "$STAGE/aieyes-dashboard"
install -m 0644 deploy/host/config.env.example "$STAGE/config.env.example"
install -m 0644 deploy/airgap/README.md "$STAGE/README.md"
install -m 0644 docs/guides/airgap-deployment.md "$STAGE/docs/"
install -m 0644 docs/guides/airgap-load-testing.md "$STAGE/docs/"

if [[ $WITH_DOCKER -eq 1 ]]; then
    require docker
    echo "==> Building and saving the Docker image"
    docker build -f deploy/docker/Dockerfile -t "aieyes-dashboard:${VERSION}" .
    docker save "aieyes-dashboard:${VERSION}" | gzip > "$STAGE/aieyes-dashboard-image-${VERSION}.tar.gz"
fi

if [[ $WITH_COMPOSE -eq 1 ]]; then
    echo "==> Adding the Docker Compose file"
    install -m 0644 deploy/airgap/docker-compose.yml "$STAGE/docker-compose.yml"
    sed "s/__VERSION__/${VERSION}/" deploy/airgap/compose.env.example > "$STAGE/compose.env.example"
    chmod 0644 "$STAGE/compose.env.example"
fi

echo "==> Checksums"
(cd "$STAGE" && find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 sha256sum > SHA256SUMS)

tar -C "$OUT" -czf "$OUT/$NAME.tar.gz" "$NAME"
(cd "$OUT" && sha256sum "$NAME.tar.gz" > "$NAME.tar.gz.sha256")

echo
echo "Bundle:   $OUT/$NAME.tar.gz"
echo "Checksum: $OUT/$NAME.tar.gz.sha256"
"$STAGE/aieyes-dashboard" --version
