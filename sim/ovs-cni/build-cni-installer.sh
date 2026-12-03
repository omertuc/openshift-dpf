#!/usr/bin/env bash
# Release tooling, not called at deploy time. BUILD_HOST optionally moves the Go build off this machine.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
src=${1:?Usage: bash build-cni-installer.sh /path/to/doca-platform}
ref=${DPF_SOURCE_REF:-710974ccc29ad7c78b3b472349ba66fecb6a6ed5}
base=${CNI_INSTALLER_IMAGE:-quay.io/otuchfel/dpf-cni-installer:v26.11.0-mytest}
# The guest rewrites only the repository, so publish under the original tag.
if [[ $base == *@* || ${base##*/} != *:?* ]]; then
    echo 'CNI_INSTALLER_IMAGE must use a tag, not a digest' >&2
    exit 2
fi
image=${IMAGE:-quay.io/otuchfel/sim-dpu:${base##*:}}
work=$(mktemp -d)
remote_work=
cleanup() {
    if [[ -n $remote_work ]]; then
        ssh "$BUILD_HOST" "rm -rf -- '$remote_work'" || true
    fi
    rm -rf -- "$work"
}
trap cleanup EXIT

compile='export GOTOOLCHAIN=auto GOMAXPROCS=6
CGO_ENABLED=0 GOOS=linux GOARCH=arm64 go build -p 4 -buildvcs=false -tags no_openssl -trimpath -o ovs ./cmd/dpf-ovs-cni'

if [[ -n ${BUILD_HOST:-} ]]; then
    remote_work=$(ssh "$BUILD_HOST" 'mktemp -d /var/tmp/dpf-sim-cni.XXXXXXXX')
    [[ $remote_work =~ ^/var/tmp/dpf-sim-cni\.[[:alnum:]]{8}$ ]]
    git -C "$src" archive "$ref" | ssh "$BUILD_HOST" "tar -xf - -C '$remote_work'"
    ssh "$BUILD_HOST" "cd '$remote_work' && git apply" < "$here/sim-sf-v26.11.patch"
    ssh "$BUILD_HOST" "cd '$remote_work' && { $compile; }"
    scp -q "$BUILD_HOST:$remote_work/ovs" "$work/ovs"
else
    mkdir "$work/src"
    git -C "$src" archive "$ref" | tar -xf - -C "$work/src"
    (cd "$work/src" && git apply "$here/sim-sf-v26.11.patch" && bash -ec "$compile")
    mv "$work/src/ovs" "$work/ovs"
    rm -rf "$work/src"
fi

# Assemble/push where the Quay credentials already live. Never copy them to BUILD_HOST.
cp "$here/Containerfile.cni-installer" "$work/Containerfile"
podman build --platform linux/arm64 --build-arg "CNI_INSTALLER_IMAGE=$base" -t "$image" "$work"
podman push "$image"
printf '%s\n' "$image"
