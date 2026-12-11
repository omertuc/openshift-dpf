//! aarch64 VMs on a libvirt hypervisor that boot as a DPU from the bf.cfg DPF installed it with:
//! the live RHCOS installer followed by boot from the installed disk, with BlueField-3 SMBIOS
//! identity (HBN's platform check), a management NIC on the hypervisor's LAN bridge, the p0 uplink
//! to the leaf router (see leaf) and, host-trusted, NICs on the links to its host (its PFs, and
//! rshim's tmfifo).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use clap::{Args, Subcommand};

use crate::cmd::{CommandExt, command};
use crate::ignition::{
    DpuMachineArgs, authorize_ssh_key, dpu_ignition, live_installer_ignition, write_ignition,
};
use crate::mac::{DPU_TMFIFO_MAC, dpu_vm_nic_mac};

const LIBVIRT_IMAGES: &str = "/var/lib/libvirt/images";
const IGNITION_VALIDATE_IMAGE: &str = "quay.io/coreos/ignition-validate:release";

/// Where the DPU's ignition comes from.
#[derive(Args)]
pub struct IgnitionSourceArgs {
    /// The bf.cfg DPF installed the DPU with (through its BMC or its host's DMS).
    #[arg(long)]
    bfcfg: PathBuf,
    /// The DPU's host node, for the host PF MAC OVN-K expects (with a wire).
    #[arg(long)]
    host_node: Option<String>,
    /// Optional SSH public key to add for debugging as core.
    #[arg(long, env = "SSH_PUBKEY")]
    ssh_pubkey: Option<PathBuf>,
}

/// Turns the bf.cfg into the DPU machine's ignition, writes it to `out` and validates it.
fn build_dpu_ignition(
    machine: &DpuMachineArgs,
    source: &IgnitionSourceArgs,
    out: &Path,
) -> Result<()> {
    let path = &source.bfcfg;
    let bfcfg = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut target = dpu_ignition(&bfcfg, machine, source.host_node.as_deref())?;
    add_debug_ssh_key(&mut target.ignition, source.ssh_pubkey.as_deref())?;
    write_ignition(
        out,
        &live_installer_ignition(&bfcfg, &target.ignition, machine.tmfifo_mac.as_deref())?,
    )?;
    let ignition_bytes =
        fs::read(out).with_context(|| format!("reading back {}", out.display()))?;
    command(
        "podman",
        ["run", "--rm", "-i", IGNITION_VALIDATE_IMAGE, "-"],
    )
    .run_with_stdin(&ignition_bytes)
    .context("validating the ignition")?;
    println!("{}: {}", out.display(), target.summary());
    Ok(())
}

fn add_debug_ssh_key(ignition: &mut serde_json::Value, path: Option<&Path>) -> Result<()> {
    if let Some(path) = path {
        let key = fs::read_to_string(path)
            .with_context(|| format!("reading SSH public key {}", path.display()))?;
        authorize_ssh_key(ignition, key.trim())?;
    }
    Ok(())
}

#[derive(Subcommand)]
pub enum DpuVmCommand {
    /// Create a VM that boots as the DPU.
    Create(Box<CreateVmArgs>),
    /// Remove the VM and its disk and ignition.
    Delete(VmTarget),
}

#[derive(Args)]
pub struct VmTarget {
    /// The DPU the VM plays (its NICs' MACs derive from it).
    dpu: String,
    /// ssh target of the aarch64 hypervisor, or `local` when running on it.
    #[arg(long, default_value = "aarchv")]
    hypervisor: String,
    /// VM name. Default: dpusim-<dpu>.
    #[arg(long)]
    name: Option<String>,
}

impl VmTarget {
    fn vm_name(&self) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| format!("dpusim-{}", self.dpu))
    }

    fn disk_path(&self) -> String {
        format!("{LIBVIRT_IMAGES}/{}.qcow2", self.vm_name())
    }

    fn ignition_path(&self) -> String {
        format!("{LIBVIRT_IMAGES}/{}.ign", self.vm_name())
    }

    fn live_initrd_path(&self) -> String {
        format!("{LIBVIRT_IMAGES}/{}.live-initrd.img", self.vm_name())
    }

    /// Stable per DPU, so reruns keep their DHCP leases.
    fn nic_mac(&self, role: &str) -> String {
        dpu_vm_nic_mac(&self.dpu, role)
    }
}

#[derive(Args)]
pub struct CreateVmArgs {
    #[command(flatten)]
    target: VmTarget,
    #[arg(long, default_value_t = 8)]
    vcpus: u32,
    /// Memory in MiB.
    #[arg(long, default_value_t = 16384)]
    memory: u32,
    /// LAN bridge on the hypervisor.
    #[arg(long, default_value = "mgmt-br")]
    mgmt_bridge: String,
    /// Bridge linked to the host's PFs.
    #[arg(long)]
    wire_bridge: Option<String>,
    /// Bridge linked to the host's tmfifo NIC (host-trusted: the dpu-agent's way to the host
    /// agent); that NIC is tmfifo_net0.
    #[arg(long)]
    tmfifo_bridge: Option<String>,
    /// Bridge to the leaf router (`leaf attach`); that NIC is the BlueField's p0 uplink.
    #[arg(long)]
    uplink_bridge: Option<String>,
    /// BlueField serial number for the VM's SMBIOS (system and baseboard), as on a real DPU.
    #[arg(long)]
    serial: Option<String>,
    /// RHCOS stream of the BlueField installer BFB.
    #[arg(long, env = "RHCOS_STREAM", default_value = "4.22-el10")]
    rhcos_stream: String,
    /// The aarch64 dpusim binary to install on the DPU. Default: this binary on aarch64, else
    /// target/aarch64-unknown-linux-musl/release/dpusim of this crate.
    #[arg(long, env = "DPUSIM_DPU_BINARY")]
    dpu_binary: Option<PathBuf>,
    #[command(flatten)]
    source: IgnitionSourceArgs,
}

impl CreateVmArgs {
    /// A NIC of the VM: (bridge, MAC).
    fn nic(&self, bridge: Option<&String>, role: &str) -> Option<(String, String)> {
        bridge.map(|bridge| (bridge.clone(), self.target.nic_mac(role)))
    }

    fn machine(&self) -> DpuMachineArgs {
        DpuMachineArgs {
            mgmt_mac: Some(self.target.nic_mac("mgmt")),
            mgmt_mtu: 1500,
            wire_mac: self
                .nic(self.wire_bridge.as_ref(), "wire")
                .map(|(_bridge, mac)| mac),
            tmfifo_mac: self
                .tmfifo_bridge
                .as_ref()
                .map(|_bridge| DPU_TMFIFO_MAC.to_owned()),
            uplink_mac: self
                .nic(self.uplink_bridge.as_ref(), "uplink")
                .map(|(_bridge, mac)| mac),
            dpu_binary: self.dpu_binary.clone(),
        }
    }
}

pub fn run(dpu_vm_command: &DpuVmCommand) -> Result<()> {
    match dpu_vm_command {
        DpuVmCommand::Create(create_args) => create(create_args),
        DpuVmCommand::Delete(delete_args) => delete(delete_args),
    }
}

/// Runs commands on the hypervisor over ssh, or here when it's `local`.
pub(crate) struct Hypervisor<'a> {
    pub(crate) ssh_target: &'a str,
}

impl Hypervisor<'_> {
    pub(crate) fn is_local(&self) -> bool {
        self.ssh_target == "local"
    }

    pub(crate) fn command(&self, words: &[&str]) -> Result<Command> {
        if self.is_local() {
            let (program, args) = words.split_first().context("empty command")?;
            let mut local = Command::new(program);
            local.args(args);
            return Ok(local);
        }
        let remote_command = shlex::try_join(words.iter().copied())
            .with_context(|| format!("quoting {words:?} for ssh"))?;
        Ok(command("ssh", [self.ssh_target, &remote_command]))
    }

    pub(crate) fn run(&self, words: &[&str]) -> Result<()> {
        self.command(words)?.run()
    }

    pub(crate) fn read(&self, words: &[&str]) -> Result<String> {
        self.command(words)?.read()
    }

    pub(crate) fn succeeds(&self, words: &[&str]) -> Result<bool> {
        self.command(words)?.succeeds()
    }

    fn copy_to(&self, local_path: &Path, remote_path: &str) -> Result<()> {
        if self.is_local() {
            fs::copy(local_path, remote_path)
                .with_context(|| format!("copying {} to {remote_path}", local_path.display()))?;
            return Ok(());
        }
        Command::new("scp")
            .arg("-q")
            .arg(local_path)
            .arg(format!("{}:{remote_path}", self.ssh_target))
            .run()
    }
}

fn delete(target: &VmTarget) -> Result<()> {
    let hypervisor = Hypervisor {
        ssh_target: &target.hypervisor,
    };
    let vm_name = target.vm_name();
    if hypervisor.succeeds(&["virsh", "dominfo", &vm_name])? {
        if hypervisor.read(&["virsh", "domstate", &vm_name])?.trim() != "shut off" {
            hypervisor.run(&["virsh", "destroy", &vm_name])?;
        }
        hypervisor.run(&["virsh", "undefine", "--nvram", &vm_name])?;
    }
    hypervisor.run(&[
        "rm",
        "-f",
        &target.disk_path(),
        &target.ignition_path(),
        &target.live_initrd_path(),
    ])?;
    println!("removed {vm_name}");
    Ok(())
}

fn create(create_args: &CreateVmArgs) -> Result<()> {
    let target = &create_args.target;
    let hypervisor = Hypervisor {
        ssh_target: &target.hypervisor,
    };
    let machine = create_args.machine();
    let local_ignition =
        tempfile::NamedTempFile::new().context("creating a temporary ignition file")?;
    build_dpu_ignition(&machine, &create_args.source, local_ignition.path())?;
    let ignition_path = target.ignition_path();
    hypervisor.copy_to(local_ignition.path(), &ignition_path)?;
    // QEMU reads the ignition (it holds bootstrap credentials): qemu-owned, 0600.
    hypervisor.run(&["chown", "qemu:qemu", &ignition_path])?;
    hypervisor.run(&["chmod", "0600", &ignition_path])?;
    hypervisor.run(&["chcon", "-t", "virt_content_t", &ignition_path])?;

    let live_boot = ensure_live_boot(&hypervisor, &create_args.rhcos_stream)?;
    let live_initrd = target.live_initrd_path();
    hypervisor.run(&[
        "cp",
        "--reflink=auto",
        &format!("{live_boot}/initramfs.img"),
        &live_initrd,
    ])?;
    hypervisor.run(&["chmod", "0600", &live_initrd])?;
    hypervisor
        .command(&["python3", "-", &ignition_path, &live_initrd])?
        .run_with_stdin(include_bytes!("append_live_ignition.py"))?;
    hypervisor.run(&[
        "qemu-img",
        "create",
        "-q",
        "-f",
        "qcow2",
        &target.disk_path(),
        "60G",
    ])?;
    let link_mtus = LinkMtus {
        wire: link_mtu(&hypervisor, create_args.wire_bridge.as_deref())?,
        tmfifo: link_mtu(&hypervisor, create_args.tmfifo_bridge.as_deref())?,
        uplink: link_mtu(&hypervisor, create_args.uplink_bridge.as_deref())?,
    };
    let mut args = virt_install_args(create_args, &link_mtus);
    args.extend(["--print-xml=1".into(), "--import".into()]);
    let installed_xml = hypervisor.read(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
    let live_xml = live_boot_xml(
        &installed_xml,
        &format!("{live_boot}/vmlinuz"),
        &live_initrd,
    )?;
    // Host-trusted SystemLevelReset shuts the guest off for an external reset.
    // Model that reset as a restart of the installed guest, not the live ISO.
    let installed_xml = if create_args.tmfifo_bridge.is_some() {
        let restart = "<on_poweroff>restart</on_poweroff>";
        if installed_xml.contains("<on_poweroff>destroy</on_poweroff>") {
            installed_xml.replace("<on_poweroff>destroy</on_poweroff>", restart)
        } else {
            anyhow::ensure!(
                !installed_xml.contains("<on_poweroff>"),
                "unexpected power-off policy"
            );
            installed_xml.replace("</domain>", &format!("  {restart}\n</domain>"))
        }
    } else {
        installed_xml
    };
    let console_log = format!("/var/log/libvirt/qemu/{}.console.log", target.vm_name());
    hypervisor.run(&["rm", "-f", &console_log])?;
    hypervisor
        .command(&["virsh", "create", "/dev/stdin"])?
        .run_with_stdin(live_xml.as_bytes())?;
    hypervisor
        .command(&["virsh", "define", "/dev/stdin"])?
        .run_with_stdin(installed_xml.as_bytes())?;
    // Boot the persistent definition only after the installer requests a reboot, so
    // the installed system never sees the live Ignition again.
    hypervisor.run(&[
        "sh",
        "-ec",
        r#"
        for i in $(seq 1 180); do
            if [ "$(LC_ALL=C virsh domstate "$1")" = 'shut off' ]; then
                if grep -Fq 'Installation complete.' "$2"; then
                    rm -f -- "$3"
                    exec virsh start "$1"
                fi
                echo "RHCOS installer stopped without completing; see $2" >&2
                exit 1
            fi
            sleep 2
        done
        echo "Timed out waiting for the RHCOS installer to reboot $1; see $2" >&2
        exit 1
    "#,
        "sh",
        &target.vm_name(),
        &console_log,
        &live_initrd,
    ])?;

    let extra_nics: String = [
        create_args
            .nic(create_args.wire_bridge.as_ref(), "wire")
            .map(|(bridge, mac)| format!(", wire {mac} on {bridge}")),
        create_args
            .tmfifo_bridge
            .as_ref()
            .map(|bridge| format!(", tmfifo {DPU_TMFIFO_MAC} on {bridge}")),
        create_args
            .nic(create_args.uplink_bridge.as_ref(), "uplink")
            .map(|(bridge, mac)| format!(", uplink p0 {mac} on {bridge}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    println!(
        "VM {} on {}: mgmt {}{extra_nics}",
        target.vm_name(),
        target.hypervisor,
        target.nic_mac("mgmt")
    );
    println!(
        "it joins the DPU cluster as Node {}; its address is that Node's InternalIP (DHCP on {})",
        target.dpu, create_args.mgmt_bridge
    );
    Ok(())
}

/// The MTUs of the links to the host (`dpusim wire` bridges: a VXLAN's, less than the LAN's) and
/// to the leaf.
struct LinkMtus {
    wire: Option<u32>,
    tmfifo: Option<u32>,
    uplink: Option<u32>,
}

/// A link bridge's MTU, which the VM's NIC on it gets (virtio tells the guest), so the guest
/// doesn't send frames the VXLAN drops.
pub(crate) fn link_mtu(hypervisor: &Hypervisor, bridge: Option<&str>) -> Result<Option<u32>> {
    bridge
        .map(|bridge| {
            let mtu = hypervisor.read(&["cat", &format!("/sys/class/net/{bridge}/mtu")])?;
            mtu.trim()
                .parse()
                .with_context(|| format!("{bridge}'s MTU {mtu:?}"))
        })
        .transpose()
}

fn virt_install_args(create_args: &CreateVmArgs, link_mtus: &LinkMtus) -> Vec<String> {
    let target = &create_args.target;
    let with_mtu = |nic: Option<(String, String)>, mtu: Option<u32>| {
        nic.map(|(bridge, mac)| (bridge, mac, mtu))
    };
    let nics = [
        Some((
            create_args.mgmt_bridge.clone(),
            target.nic_mac("mgmt"),
            None,
        )),
        with_mtu(
            create_args.nic(create_args.wire_bridge.as_ref(), "wire"),
            link_mtus.wire,
        ),
        with_mtu(
            create_args
                .tmfifo_bridge
                .clone()
                .map(|bridge| (bridge, DPU_TMFIFO_MAC.to_owned())),
            link_mtus.tmfifo,
        ),
        with_mtu(
            create_args.nic(create_args.uplink_bridge.as_ref(), "uplink"),
            link_mtus.uplink,
        ),
    ];
    let network_args = nics.into_iter().flatten().flat_map(|(bridge, mac, mtu)| {
        let mtu = mtu
            .map(|mtu| format!(",mtu.size={mtu}"))
            .unwrap_or_default();
        [
            "--network".to_owned(),
            format!("bridge={bridge},model=virtio,mac={mac}{mtu}"),
        ]
    });
    let words = [
        "virt-install".to_owned(),
        "--name".to_owned(),
        target.vm_name(),
        "--arch=aarch64".to_owned(),
        "--machine=virt".to_owned(),
        "--boot=uefi".to_owned(),
        format!("--vcpus={}", create_args.vcpus),
        format!("--memory={}", create_args.memory),
        "--osinfo=detect=on,require=off".to_owned(),
        format!("--disk=path={},format=qcow2,bus=virtio", target.disk_path()),
    ];
    let serial = create_args
        .serial
        .as_ref()
        .map(|serial| {
            (
                format!(",system.serial={serial}"),
                format!(",baseBoard.serial={serial}"),
            )
        })
        .unwrap_or_default();
    let tail_words = [
        format!(
            "--sysinfo=smbios,system.manufacturer=Nvidia,system.product=BlueField-3{},baseBoard.manufacturer=Nvidia,baseBoard.product=BlueField-3{}",
            serial.0, serial.1
        ),
        // Every DPU's tmfifo NIC has the same MAC, as on BlueFields; each is on its own link.
        "--check=mac_in_use=off".to_owned(),
        "--graphics=none".to_owned(),
        "--noautoconsole".to_owned(),
        format!(
            "--serial=pty,log.file=/var/log/libvirt/qemu/{}.console.log,log.append=on",
            target.vm_name()
        ),
    ];
    words
        .into_iter()
        .chain(network_args)
        .chain(tail_words)
        .collect()
}

fn live_boot_xml(installed: &str, kernel: &str, initrd: &str) -> Result<String> {
    // virt-install's --install strips UEFI and stages temporary kernel files. Keep the
    // persistent domain's UEFI setup: the installer writes an EFI boot entry to its NVRAM.
    for marker in ["</os>", "</domain>"] {
        anyhow::ensure!(
            installed.matches(marker).count() == 1,
            "missing or duplicate domain XML marker {marker}"
        );
    }
    let escape = |path: &str| {
        path.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('\'', "&apos;")
    };
    let kernel = escape(kernel);
    let initrd = escape(initrd);
    Ok(installed
        .replace("</os>", &format!("  <kernel>{kernel}</kernel>\n    <initrd>{initrd}</initrd>\n    <cmdline>console=ttyAMA0 ignition.firstboot ignition.platform.id=qemu</cmdline>\n  </os>"))
        .replace("<on_reboot>restart</on_reboot>", "")
        .replace("</domain>", "  <on_reboot>destroy</on_reboot>\n</domain>"))
}

fn ensure_live_boot(hypervisor: &Hypervisor, rhcos_stream: &str) -> Result<String> {
    anyhow::ensure!(
        !rhcos_stream.is_empty()
            && rhcos_stream
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-'),
        "invalid RHCOS stream"
    );
    let cache = format!("{LIBVIRT_IMAGES}/rhcos-{rhcos_stream}-bluefield-live");
    let source = format!(
        "https://mirror.openshift.com/pub/openshift-v4/aarch64/dependencies/rhcos/{rhcos_stream}/latest/rhcos-nvidiabluefield.aarch64.bfb"
    );
    hypervisor
        .command(&["python3", "-", &cache, &source])?
        .run_with_stdin(include_bytes!("extract_rhcos_live.py"))?;
    Ok(cache)
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    #[derive(Parser)]
    struct CreateVmCli {
        #[command(flatten)]
        create_args: CreateVmArgs,
    }

    #[test]
    fn debug_ssh_key_is_optional_but_an_explicit_path_must_be_readable() -> Result<()> {
        let original = serde_json::json!({"passwd": {"users": [{
            "name": "core", "sshAuthorizedKeys": ["existing key"]
        }]}});
        let mut ignition = original.clone();
        add_debug_ssh_key(&mut ignition, None)?;
        assert_eq!(ignition, original);

        let dir = tempfile::tempdir()?;
        let path = dir.path().join("debug.pub");
        assert!(add_debug_ssh_key(&mut ignition, Some(&path)).is_err());
        fs::write(&path, "ssh-ed25519 test debug\n")?;
        add_debug_ssh_key(&mut ignition, Some(&path))?;
        assert_eq!(
            ignition,
            serde_json::json!({"passwd": {"users": [{
                "name": "core", "sshAuthorizedKeys": ["existing key", "ssh-ed25519 test debug"]
            }]}})
        );
        Ok(())
    }

    #[test]
    fn live_boot_keeps_uefi_and_does_not_reboot_into_installer() -> Result<()> {
        let installed = r#"<domain><os firmware="efi"><type>hvm</type></os></domain>"#;
        let live = live_boot_xml(installed, "/boot/test/vmlinuz", "/vm/test.initrd")?;
        xmltree::Element::parse(live.as_bytes())?;
        assert!(live.contains(r#"<os firmware="efi">"#));
        assert!(live.contains("<kernel>/boot/test/vmlinuz</kernel>"));
        assert!(live.contains("<on_reboot>destroy</on_reboot>"));
        assert!(live.contains("<initrd>/vm/test.initrd</initrd>"));
        Ok(())
    }

    #[test]
    fn virt_install_puts_mgmt_wire_tmfifo_uplink_nics_in_order() -> Result<()> {
        let cli = CreateVmCli::try_parse_from([
            "create",
            "--bfcfg",
            "/tmp/bf.cfg",
            "--wire-bridge",
            "br-dpusim1",
            "--tmfifo-bridge",
            "dst-x",
            "--uplink-bridge",
            "dsu-x",
            "my-dpu",
        ])?;
        let link_mtus = LinkMtus {
            wire: Some(1450),
            tmfifo: Some(1450),
            uplink: Some(9000),
        };
        let install_args = virt_install_args(&cli.create_args, &link_mtus);
        let networks: Vec<&str> = install_args
            .iter()
            .zip(install_args.iter().skip(1))
            .filter(|(flag, _value)| *flag == "--network")
            .map(|(_flag, value)| value.as_str())
            .collect();
        let mac = |role| dpu_vm_nic_mac("my-dpu", role);
        let expected_networks = [
            format!("bridge=mgmt-br,model=virtio,mac={}", mac("mgmt")),
            format!(
                "bridge=br-dpusim1,model=virtio,mac={},mtu.size=1450",
                mac("wire")
            ),
            format!("bridge=dst-x,model=virtio,mac={DPU_TMFIFO_MAC},mtu.size=1450"),
            format!(
                "bridge=dsu-x,model=virtio,mac={},mtu.size=9000",
                mac("uplink")
            ),
        ];
        assert_eq!(networks, expected_networks);
        assert_eq!(
            install_args.iter().take(3).collect::<Vec<_>>(),
            ["virt-install", "--name", "dpusim-my-dpu"]
        );
        assert!(!install_args.iter().any(|arg| arg.contains("fw_cfg")));
        Ok(())
    }
}
