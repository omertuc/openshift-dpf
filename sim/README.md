# Simulated BlueField DPUs

The pieces [dpusimaas](https://github.com/rh-ecosystem-edge/dpusimaas) runs to give DPF simulated
DPUs. openshift-dpf's `SIMULATED_DPUS_ONLY` sets up the cluster side.

| Directory | What | Built by |
|---|---|---|
| `dpusim/` | Rust CLI. On the hypervisors: DPU VMs booted from DPF's bf.cfg (`dpu-vm`), host VMs with a patched-QEMU BlueField-3 (`host-vm`), the VXLAN links between them (`wire`). On the DPU VM: DPF's OVS bridges and representors (`dpu-ovs`), the BlueField hardware the dpu-agent sees (`agent-hw`). | dpusimaas `make build-dpusim` |
| `sf-device-plugin/` | Advertises simulated SFs (`nvidia.com/bf_sf`) on the DPU, for HBN. A static pod dpusim puts in the DPU's ignition. | `podman build` (see its Containerfile), `quay.io/otuchfel/sim-dpu:sf-device-plugin` |
| `ovs-cni/` | Patched DPF 26.11 OVS CNI: connects a simulated SF to its pod as a veth. The CNI installer carries this binary, leaving its other plugins intact. | `ovs-cni/build-cni-installer.sh`, `quay.io/otuchfel/sim-dpu:v26.11.0-mytest` |

To publish a new ARM64 simulator installer, run `bash sim/ovs-cni/build-cni-installer.sh /path/to/doca-platform` from a machine logged in to Quay. Optionally set `BUILD_HOST` to run only the compilation on an SSH host. Set `DPF_SOURCE_REF` and `CNI_INSTALLER_IMAGE` together when moving to another DPF build. The script publishes under the base installer's tag. The older `build.sh` targets the standalone DPF 26.4 installer only.

Simulator-generated Ignition redirects pulls from `quay.io/otuchfel/dpf-cni-installer` to `quay.io/otuchfel/sim-dpu` in the guest's container runtime. DPF still requests its regular installer image and tag. A missing patched tag fails the pull rather than falling back to the stock image. This applies only to simulated DPU guests; no deployment config changes or lease-time builds are needed.
