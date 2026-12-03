#!/usr/bin/env bash
# Build/publish the ARM64 simulator SFC image. BUILD_HOST can offload Go compilation.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
src=${1:?Usage: bash build.sh /path/to/doca-platform}
ref=${DPF_SOURCE_REF:-710974ccc29ad7c78b3b472349ba66fecb6a6ed5}
base=${DPF_SYSTEM_IMAGE:-quay.io/otuchfel/dpf-system:v26.11.0-mytest}
if [[ $base == *@* || ${base##*/} != *:?* ]]; then
    echo 'DPF_SYSTEM_IMAGE must use a tag, not a digest' >&2
    exit 2
fi
image=${IMAGE:-quay.io/otuchfel/sim-dpf-system:${base##*:}}
work=$(mktemp -d)
remote_work=
cleanup() {
    if [[ -n $remote_work ]]; then
        ssh "$BUILD_HOST" "rm -rf -- '$remote_work'" || true
    fi
    rm -rf -- "$work"
}
trap cleanup EXIT
compile='set -e
export GOTOOLCHAIN=auto GOMAXPROCS=6
go test -p 4 ./cmd/sfc-controller
CGO_ENABLED=0 GOOS=linux GOARCH=arm64 go build -p 4 -buildvcs=false -trimpath -o sfc-controller ./cmd/sfc-controller'

if [[ -n ${BUILD_HOST:-} ]]; then
    remote_work=$(ssh "$BUILD_HOST" 'mktemp -d /var/tmp/dpf-sim-sfc.XXXXXXXX')
    [[ $remote_work =~ ^/var/tmp/dpf-sim-sfc\.[[:alnum:]]{8}$ ]]
    git -C "$src" archive "$ref" | ssh "$BUILD_HOST" "tar -xf - -C '$remote_work'"
    ssh "$BUILD_HOST" "cd '$remote_work' && git apply" < "$here/use-sim-ecpf.patch"
    scp -q "$here"/sim_ecpf{,_test}.go "$BUILD_HOST:$remote_work/cmd/sfc-controller/"
    ssh "$BUILD_HOST" "cd '$remote_work' && { $compile; }"
    scp -q "$BUILD_HOST:$remote_work/sfc-controller" "$work/sfc-controller"
else
    mkdir "$work/src"
    git -C "$src" archive "$ref" | tar -xf - -C "$work/src"
    cp "$here"/sim_ecpf{,_test}.go "$work/src/cmd/sfc-controller/"
    (cd "$work/src" && git apply "$here/use-sim-ecpf.patch" && bash -c "$compile")
    mv "$work/src/sfc-controller" "$work/sfc-controller"
    rm -rf "$work/src"
fi

cp "$here/Containerfile" "$work/Containerfile"
podman build --platform linux/arm64 --build-arg "DPF_SYSTEM_IMAGE=$base" -t "$image" "$work"
podman push "$image"
printf '%s\n' "$image"
