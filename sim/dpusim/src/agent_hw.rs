//! Zero Trust DPU machines run DPF's real dpu-agent, whose last steps configure BlueField
//! hardware a VM doesn't have: NVConfig (devlink ports, mlxconfig), reboot handling
//! (/dev/mst, mlxfwreset), the kernel command line check, SFs (mlnx-sf) and VF MACs
//! (smart_nic). The agent alone sees a BlueField instead, in its own mount namespace
//! (a drop-in on dpu-agent.service): stand-in tools first in its PATH, and sysfs, /dev/mst
//! and /proc/cmdline overlays that `dpusim agent-hw` prepares before it starts. The rest of
//! the machine sees the real VM.
//!
//! The PCI address and the p0 uplink are the ones the agent expects (0000:03:00.0 is
//! hardcoded in its SF and VF MAC steps); in the VM that address is some other device,
//! whose sysfs directory the agent alone sees replaced.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use clap::Args;

/// Where `dpusim agent-hw` puts what the agent sees.
const RUNTIME: &str = "/run/dpusim-agent-hw";
/// The BlueField's PF0, as the agent's SF and VF MAC steps hardcode it.
const PF0_PCI: &str = "0000:03:00.0";
const BF3_PCI_DEVICE: &str = "0xa2dc";
const MELLANOX_PCI_VENDOR: &str = "0x15b3";
const FLAVOR: &str = "/etc/dpf/dpuflavor.yaml";
const MST_DEVICE: &str = "mt41692_pciconf0";

/// mlxconfig, also for the whole machine (see `MLXCONFIG_ON_DPU`).
pub const MLXCONFIG: &str = include_str!("agent_hw/mlxconfig");
/// DPF's node-problem-detector queries the DPU mode with mlxconfig, outside the agent's namespace.
pub const MLXCONFIG_ON_DPU: &str = "/usr/local/bin/mlxconfig";

/// The stand-in tools, first in the agent's PATH: (path, script).
pub const TOOLS: [(&str, &str); 5] = [
    (
        "/usr/local/libexec/dpusim-agent-hw/devlink",
        include_str!("agent_hw/devlink"),
    ),
    ("/usr/local/libexec/dpusim-agent-hw/mlxconfig", MLXCONFIG),
    (
        "/usr/local/libexec/dpusim-agent-hw/mlxfwreset",
        include_str!("agent_hw/mlxfwreset"),
    ),
    (
        "/usr/local/libexec/dpusim-agent-hw/mlxprivhost",
        include_str!("agent_hw/mlxprivhost"),
    ),
    (
        "/usr/local/libexec/dpusim-agent-hw/mlnx-sf",
        include_str!("agent_hw/mlnx-sf"),
    ),
];

/// Prepares the overlays before dpu-agent.service starts.
pub const SETUP_UNIT: &str = "[Unit]
Description=Simulated BlueField hardware for the dpu-agent (simulation)
After=dpf-ovs-sim.service
Before=dpu-agent.service

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/local/bin/dpusim agent-hw

[Install]
RequiredBy=dpu-agent.service
";

/// The dpu-agent's view: stand-in tools first, and the overlays (colons in paths are escaped).
pub const AGENT_DROPIN_PATH: &str =
    "/etc/systemd/system/dpu-agent.service.d/50-dpusim-agent-hw.conf";
pub const AGENT_DROPIN: &str = "# dpusim: the dpu-agent alone sees simulated BlueField hardware
[Unit]
# RHCOS in the simulator has no hardware /etc/mlnx-release marker.
ConditionPathExists=
ConditionPathExists=/usr/local/bin/dpu-agent
Requires=dpusim-agent-hw.service
After=dpusim-agent-hw.service

[Service]
Environment=PATH=/usr/local/libexec/dpusim-agent-hw:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin
BindReadOnlyPaths=/run/dpusim-agent-hw/cmdline:/proc/cmdline
BindPaths=/run/dpusim-agent-hw/pci:/sys/bus/pci/devices/0000\\:03\\:00.0
BindPaths=/run/dpusim-agent-hw/p0:/sys/class/net/p0
BindPaths=/run/dpusim-agent-hw/mst:/dev/mst
";

/// `agent-hw`: run on the DPU machine before the dpu-agent starts.
#[derive(Args)]
pub struct AgentHwArgs {}

pub fn run(_args: &AgentHwArgs) -> Result<()> {
    let runtime = Path::new(RUNTIME);
    write_pci_metadata(runtime).context("preparing the BlueField PCI sysfs overlay")?;
    // p0 (the uplink NIC, or the veth dpu-ovs made): a switchdev uplink with no VFs yet.
    let p0 = runtime.join("p0");
    fs::create_dir_all(p0.join("smart_nic"))?;
    fs::write(p0.join("phys_switch_id"), "1\n")?;
    fs::write(p0.join("phys_port_name"), "p0\n")?;
    if let Ok(address) = fs::read_to_string("/sys/class/net/p0/address") {
        fs::write(p0.join("address"), address)?;
    }
    // One MST device, and /dev/mst itself for the overlay to land on.
    fs::create_dir_all(runtime.join("mst"))?;
    fs::write(runtime.join("mst").join(MST_DEVICE), "")?;
    fs::create_dir_all("/dev/mst").context("creating /dev/mst")?;
    // The kernel command line the flavor asks for, as if the agent had set it.
    let cmdline = fs::read_to_string("/proc/cmdline").context("reading /proc/cmdline")?;
    let wanted = match fs::read_to_string(FLAVOR) {
        Ok(flavor) => kernel_parameters(&flavor),
        // Newer DPF reads the flavor from the API, not an installed YAML.
        // The installer already supplied the requested parameters; expose the
        // BlueField early console address to the agent instead of QEMU's UART.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            kernel_parameters_from_simulated_cmdline(&cmdline)
        }
        Err(err) => return Err(err).with_context(|| format!("reading {FLAVOR}")),
    };
    fs::write(
        runtime.join("cmdline"),
        format!("{} {}\n", cmdline.trim(), wanted.join(" ")),
    )?;
    println!(
        "dpu-agent sees a BlueField: PF0 {PF0_PCI} with uplink p0, /dev/mst/{MST_DEVICE}, {} kernel parameters",
        wanted.len()
    );
    Ok(())
}

/// The agent resolves devlink's p0 through the netdev's uevent, then identifies its PCI device.
fn write_pci_metadata(runtime: &Path) -> Result<()> {
    let pci = runtime.join("pci");
    let p0_device = runtime.join("p0/device");
    fs::create_dir_all(pci.join("net/p0"))?;
    fs::create_dir_all(&p0_device)?;
    fs::write(
        p0_device.join("uevent"),
        format!("PCI_SLOT_NAME={PF0_PCI}\n"),
    )?;
    fs::write(pci.join("device"), format!("{BF3_PCI_DEVICE}\n"))?;
    fs::write(pci.join("vendor"), format!("{MELLANOX_PCI_VENDOR}\n"))?;
    Ok(())
}

/// The flavor's spec.grub.kernelParameters (a YAML list, read without a YAML parser: the items
/// of the `kernelParameters:` key, indented deeper than it).
fn kernel_parameters_from_simulated_cmdline(cmdline: &str) -> Vec<String> {
    if cmdline
        .split_whitespace()
        .any(|arg| arg == "earlycon=pl011,0x09000000")
    {
        vec!["earlycon=pl011,0x13010000".to_owned()]
    } else {
        Vec::new()
    }
}

fn kernel_parameters(flavor: &str) -> Vec<String> {
    let mut lines = flavor.lines();
    let Some(key_indent) = lines
        .by_ref()
        .find_map(|line| (line.trim_start() == "kernelParameters:").then(|| indent(line)))
    else {
        return Vec::new();
    };
    lines
        .take_while(|line| {
            let depth = indent(line);
            line.trim().is_empty() || depth > key_indent || line.trim_start().starts_with("- ")
        })
        .filter_map(|line| line.trim().strip_prefix("- "))
        .map(|item| item.trim().trim_matches(['\'', '"']).to_owned())
        .collect()
}

fn indent(line: &str) -> usize {
    line.chars().take_while(|c| c.is_whitespace()).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mlxconfig_lists_and_persists_firmware_settings() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let script = tmp.path().join("mlxconfig");
        fs::write(&script, MLXCONFIG)?;
        let run = |args: &[&str]| {
            std::process::Command::new("bash")
                .arg(&script)
                .args(args)
                .env("DPUSIM_MLXCONFIG_STATE_DIR", tmp.path().join("state"))
                .output()
        };
        let query = |args: &[&str]| -> Result<String> {
            let out = run(args)?;
            anyhow::ensure!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            Ok(String::from_utf8(out.stdout)?)
        };
        let defaults = query(&["q"])?;
        assert!(defaults.contains("EMBEDDED_CPU(1)"));
        assert!(defaults.contains("PF_NUM_PF_MSIX"));
        assert!(
            run(&[
                "-d",
                PF0_PCI,
                "-y",
                "--with_default",
                "set",
                "NUM_OF_VFS=46",
                "LINK_TYPE_P1=IB"
            ])?
            .status
            .success()
        );
        let out = query(&["-e", "query", "NUM_OF_VFS", "LINK_TYPE_P1"])?;
        assert_eq!(
            out.lines()
                .nth(1)
                .unwrap()
                .split_whitespace()
                .collect::<Vec<_>>(),
            ["NUM_OF_VFS", "0", "46", "46"]
        );
        assert!(out.contains("IB(1)"));
        assert!(!run(&["set", "NUM_OF_VFS=7", "UNKNOWN=1"])?.status.success());
        assert_eq!(query(&["-e", "query", "NUM_OF_VFS", "LINK_TYPE_P1"])?, out);
        assert!(run(&["-y", "reset"])?.status.success());
        assert_eq!(query(&["q"])?, defaults);
        Ok(())
    }

    #[test]
    fn supplies_the_pci_identity_for_devlinks_physical_port() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let runtime = tmp.path();
        write_pci_metadata(runtime)?;
        assert!(runtime.join("pci/net/p0").is_dir());
        assert_eq!(
            fs::read_to_string(runtime.join("p0/device/uevent"))?,
            "PCI_SLOT_NAME=0000:03:00.0\n"
        );
        assert_eq!(fs::read_to_string(runtime.join("pci/device"))?, "0xa2dc\n");
        assert_eq!(fs::read_to_string(runtime.join("pci/vendor"))?, "0x15b3\n");
        Ok(())
    }

    #[test]
    fn reads_the_flavor_kernel_parameters() {
        let flavor = "spec:
  dpuMode: zero-trust
  grub:
    kernelParameters:
    - console=hvc0
    - 'earlycon=pl011,0x13010000'
    - hugepages=3072
  nvconfig:
  - device: '*'
";
        assert_eq!(
            kernel_parameters(flavor),
            [
                "console=hvc0",
                "earlycon=pl011,0x13010000",
                "hugepages=3072"
            ]
        );
    }

    #[test]
    fn derives_only_the_hardware_uart_alias_without_a_local_flavor() {
        assert_eq!(
            kernel_parameters_from_simulated_cmdline(
                "console=ttyAMA0 earlycon=pl011,0x09000000 hugepages=250"
            ),
            ["earlycon=pl011,0x13010000"]
        );
        assert!(
            kernel_parameters_from_simulated_cmdline("console=ttyAMA0 hugepages=250").is_empty()
        );
    }

    #[test]
    fn no_kernel_parameters() {
        assert!(kernel_parameters("spec:\n  dpuMode: dpu\n").is_empty());
    }
}
