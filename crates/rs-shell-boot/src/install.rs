//! `--install-hkcu`: makes this program the shell of the current user.

use std::path::Path;

use anyhow::{Context, bail};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

use crate::registry::{self, WINLOGON};

const POLICY: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\System";
const MAPPING: &str =
    r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\IniFileMapping\system.ini\boot";
const BIOS: &str = r"HARDWARE\DESCRIPTION\System\BIOS";
const STOCK_MAPPING: &str = r"SYS:Microsoft\Windows NT\CurrentVersion\Winlogon";

/// Every program that has to be in the same folder.
pub const FILES: [&str; 9] = [
    "rs-shell-boot.exe",
    "rs-bar.exe",
    "rs-desktop.exe",
    "rs-launcher.exe",
    "rs-files.exe",
    "rs-tasks.exe",
    "rs-settings.exe",
    "rs-apps.exe",
    "rs-orbit.exe",
];

pub fn install(outside_vm: bool) -> anyhow::Result<String> {
    let machine = machine();
    if !outside_vm && !is_virtual(&machine) {
        bail!(
            "this does not look like a virtual machine ({machine}).\n\
             Try rs-shell as the shell in a VM first. If you really mean this computer, use\n  \
             rs-shell-boot.exe --install-hkcu --not-a-vm"
        );
    }
    let exe = std::env::current_exe().context("cannot find my own path")?;
    let folder = exe.parent().context("cannot find my own folder")?;
    for file in FILES {
        if !folder.join(file).is_file() {
            bail!("{file} is missing in {}", folder.display());
        }
    }
    let value = shell_value(&exe)?;
    // Both would win over the value we write, or at least make it unclear who does.
    if let Some(shell) = read(HKEY_CURRENT_USER, POLICY, "Shell")? {
        bail!("a policy already sets the shell to {shell:?}; remove that first");
    }

    let previous = read(HKEY_CURRENT_USER, WINLOGON, "Shell")?;
    let backup = back_up(previous.as_deref())?;
    registry::write_string(WINLOGON, "Shell", &value).context("could not write the registry")?;
    if read(HKEY_CURRENT_USER, WINLOGON, "Shell")?.as_deref() != Some(value.as_str()) {
        bail!("the registry value did not stick");
    }

    let mut lines = vec![
        format!(r"HKCU\{WINLOGON}\Shell = {value}"),
        format!("previous value: {}", previous.as_deref().unwrap_or("(none, explorer.exe)")),
        format!("backup: {}", backup.display()),
        "Only this user is affected. HKLM and IniFileMapping were not changed.".to_owned(),
    ];
    if read(HKEY_LOCAL_MACHINE, MAPPING, "Shell")?.is_some_and(|value| value != STOCK_MAPPING) {
        lines.push("note: IniFileMapping is not at its Windows default on this computer".into());
    }
    lines.push("Sign out and in again to use it. To undo: rs-shell-boot.exe --restore".into());
    Ok(lines.join("\n"))
}

/// The opposite, for the next sign-in. What runs now goes on.
pub fn remove() -> anyhow::Result<String> {
    let removed = registry::restore_explorer(WINLOGON).context("could not write the registry")?;
    Ok(if removed {
        "explorer.exe is the shell again from the next sign-in on".to_owned()
    } else {
        "explorer.exe is the shell already".to_owned()
    })
}

/// The command line for `userinit.exe`, which treats a comma as the start of another program.
fn shell_value(exe: &Path) -> anyhow::Result<String> {
    let path = exe.to_str().context("the path is not valid Unicode")?;
    if path.contains([',', '"']) {
        bail!("move rs-shell to a folder without commas: {path}");
    }
    if path.starts_with(r"\\") {
        bail!("move rs-shell to a local disk: {path} may not be there yet at sign-in");
    }
    Ok(if path.contains(' ') { format!("\"{path}\"") } else { path.to_owned() })
}

fn back_up(previous: Option<&str>) -> anyhow::Result<std::path::PathBuf> {
    let folder = rs_ipc::paths::data_dir()?.join("backup");
    std::fs::create_dir_all(&folder)?;
    let seconds = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs();
    let file = folder.join(format!("winlogon-shell-{seconds}.txt"));
    std::fs::write(&file, previous.unwrap_or("(not set)")).context("could not write the backup")?;
    Ok(file)
}

fn read(root: HKEY, key: &str, name: &str) -> anyhow::Result<Option<String>> {
    registry::read_string(root, key, name).with_context(|| format!(r"could not read {key}\{name}"))
}

/// What the firmware calls itself.
fn machine() -> String {
    let value = |name| {
        registry::read_string(HKEY_LOCAL_MACHINE, BIOS, name).ok().flatten().unwrap_or_default()
    };
    format!("{} {}", value("SystemManufacturer"), value("SystemProductName")).trim().to_owned()
}

fn is_virtual(machine: &str) -> bool {
    let machine = machine.to_lowercase();
    ["virtualbox", "virtual machine", "vmware", "qemu", "kvm", "parallels", "bochs"]
        .iter()
        .any(|name| machine.contains(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_machines_are_recognized() {
        assert!(is_virtual("innotek GmbH VirtualBox"));
        assert!(is_virtual("Microsoft Corporation Virtual Machine"));
        assert!(!is_virtual("ASUS System Product Name"));
        assert!(!is_virtual("Microsoft Corporation Surface Pro"));
    }

    #[test]
    fn paths_that_userinit_would_misread() {
        let value = |path: &str| shell_value(Path::new(path));
        assert_eq!(value(r"C:\rs-shell\a.exe").unwrap(), r"C:\rs-shell\a.exe");
        assert_eq!(value(r"C:\my shell\a.exe").unwrap(), "\"C:\\my shell\\a.exe\"");
        assert!(value(r"C:\a,b\a.exe").is_err());
        assert!(value(r"\\vboxsvr\share\a.exe").is_err());
    }
}
