# Simulated BlueField DPUs

The pieces [dpusimaas](https://github.com/rh-ecosystem-edge/dpusimaas) runs to give DPF simulated
DPUs. openshift-dpf's `SIMULATED_DPUS_ONLY` sets up the cluster side.

| Directory | What | Built by |
|---|---|---|
| `dpusim/` | Rust CLI. On the hypervisors: DPU VMs booted from DPF's bf.cfg (`dpu-vm`), host VMs with a patched-QEMU BlueField-3 (`host-vm`), the VXLAN links between them (`wire`). On the DPU VM: DPF's OVS bridges and representors (`dpu-ovs`), the BlueField hardware the dpu-agent sees (`agent-hw`). | dpusimaas `make build-dpusim` |
| `sf-device-plugin/` | Advertises simulated SFs (`nvidia.com/bf_sf`) on the DPU, for HBN. A static pod dpusim puts in the DPU's ignition. | `podman build` (see its Containerfile), `quay.io/otuchfel/sim-dpu:sf-device-plugin` |
| `ovs-cni/` | Patched DPF 26.11 OVS CNI: connects a simulated SF to its pod as a veth. The CNI installer carries this binary, leaving its other plugins intact. | `ovs-cni/build-cni-installer.sh`, `quay.io/otuchfel/sim-dpu:v26.11.0-mytest` |
| `sfc-controller/` | Patched SFC resolver: maps PF/VF service interfaces to dpusim's veth representors rather than kernel devlink hardware. | `sfc-controller/build.sh`, `quay.io/otuchfel/sim-dpf-system:v26.11.0-mytest` |

To publish a new ARM64 simulator installer, run `bash sim/ovs-cni/build-cni-installer.sh /path/to/doca-platform` from a machine logged in to Quay. Optionally set `BUILD_HOST` to run only the compilation on an SSH host. Set `DPF_SOURCE_REF` and `CNI_INSTALLER_IMAGE` together when moving to another DPF build. The script publishes under the base installer's tag. The older `build.sh` targets the standalone DPF 26.4 installer only.

Build the SFC variant with `bash sim/sfc-controller/build.sh /path/to/doca-platform`. It replaces only `/sfc-controller` in the DPF system image. Set `DPF_SOURCE_REF` and `DPF_SYSTEM_IMAGE` together when updating it. The guest must have pull access to the published repository.

With [DPF HCP Provisioner #385](https://github.com/rh-ecosystem-edge/dpf-hcp-provisioner-operator/pull/385), the live installer can deploy the BlueField OS image before the first disk boot. The simulator rewrites the installer to mount the virtio disk's `vda3` and `vda4` partitions and use the live virtio management network in Zero Trust. It still uses the provisioner's registry credentials and reachability check. No simulator-specific provisioner build is needed.

On boot, `dpusim` exposes `phys_port_name` and `phys_switch_id` on the actual host PF veth (`rep0-0`) before kubelet starts. The unmodified DPF node problem detector reads them through the guest's `/sys` mount. No health check is disabled.

In Zero Trust, simulator Ignition adds an HBN Supervisor drop-in through the chart's existing `/var/lib/hbn/etc/supervisor/conf.d` host mount. It waits for the initial FRR startup marker before launching stock NVUE. HBN 3.4.0 can otherwise restart routing while its first launcher is still waiting for Zebra, leaving the old `watchfrr` running and BGP down. This changes startup order only on simulated DPUs; it does not modify the HBN image or configure the routing service.

A second Zero Trust Supervisor drop-in disables `nl2doca` and its NVUE reload hook on the simulator. `nl2doca` programs OVS-DOCA's explicit VXLAN tunnel push, which kernel OVS rejects with `Invalid argument`; locally generated HBN traffic does not exercise that datapath. The stock HBN sidecar's port-pair flows deliver traffic to the HBN container, where Linux and FRR handle forwarding and VXLAN. The service chain remains in place; no changes are made to physical DPUs.

Simulator-generated Ignition redirects `quay.io/otuchfel/dpf-cni-installer` to `quay.io/otuchfel/sim-dpu` and `quay.io/otuchfel/dpf-system` to `quay.io/otuchfel/sim-dpf-system`. DPF still requests its regular images and tags; a missing patched tag fails the pull rather than falling back to the stock image. This applies only to simulated DPU guests; no deployment config changes or lease-time builds are needed.
