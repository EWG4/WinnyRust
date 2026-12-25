use std::path::PathBuf;

use anyhow::bail;
use rs_ipc::config::{self, Config};
use windows::{
    Win32::NetworkManagement::NetManagement::{
        FILTER_NORMAL_ACCOUNT, NetApiBufferFree, NetUserChangePassword, NetUserEnum,
        UF_ACCOUNTDISABLE, USER_INFO_2, USER_PRIV_ADMIN,
    },
    core::{HSTRING, PCWSTR, PWSTR},
};

use super::{Flag, Hive, children, number_choice};
use crate::{
    admin::{self, Task},
    model::{After, Page, Row},
    sys,
};

struct User {
    name: String,
    full_name: String,
    admin: bool,
    disabled: bool,
}

fn copy(text: PWSTR) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: a NUL-terminated string from Windows.
    unsafe { String::from_utf16_lossy(text.as_wide()) }
}

fn users() -> Vec<User> {
    let mut buffer = std::ptr::null_mut();
    let (mut count, mut total) = (0, 0);
    // SAFETY: Windows allocates the array of `count` entries, which is copied and released.
    unsafe {
        let all = u32::MAX;
        let filter = FILTER_NORMAL_ACCOUNT;
        NetUserEnum(None, 2, filter, &mut buffer, all, &mut count, &mut total, None);
        if buffer.is_null() {
            return Vec::new();
        }
        let list = std::slice::from_raw_parts(buffer.cast::<USER_INFO_2>(), count as usize);
        let users = list
            .iter()
            .map(|user| User {
                name: copy(user.usri2_name),
                full_name: copy(user.usri2_full_name),
                admin: user.usri2_priv == USER_PRIV_ADMIN,
                disabled: user.usri2_flags.0 & UF_ACCOUNTDISABLE.0 != 0,
            })
            .collect();
        NetApiBufferFree(Some(buffer.cast_const().cast()));
        users
    }
}

fn me() -> String {
    std::env::var("USERNAME").unwrap_or_default()
}

pub fn rows() -> Vec<Row> {
    let me = me();
    let user = users().into_iter().find(|user| user.name.eq_ignore_ascii_case(&me));
    let kind = if user.as_ref().is_some_and(|user| user.admin) { "Administrator" } else { "User" };
    let name = user.map(|user| user.full_name).filter(|name| !name.is_empty()).unwrap_or(me);
    let mut rows = vec![Row::new('\u{E77B}', name).group("You").text(kind)];
    let mut pages = children(
        Page::Accounts,
        &[
            (Page::YourInfo, "Name and picture"),
            (Page::SignIn, "Password, dynamic lock"),
            (Page::Users, "Who else uses this computer"),
            (Page::Backup, "Files and settings"),
            (Page::Workplace, "Organizations this computer belongs to"),
        ],
    );
    if let Some(first) = pages.first_mut() {
        first.group = Some("Account settings");
    }
    rows.extend(pages);
    rows
}

pub fn info_rows() -> Vec<Row> {
    let me = me();
    let user = users().into_iter().find(|user| user.name.eq_ignore_ascii_case(&me));
    let picture = Config::load().unwrap_or_default().launcher.picture;
    let own = me.clone();
    let mut rows = vec![
        Row::new('\u{E77B}', "Sign-in name").text(me.clone()),
        Row::new('\u{E8AC}', "Full name")
            .about(user.as_ref().map(|user| user.full_name.clone()).unwrap_or_default())
            .admin()
            .ask("Change", "Your full name", "Name", move |name| {
                let name = format!("/fullname:{}", name.trim());
                admin::ask(&[Task::run(&["net.exe", "user", &own, &name])])?;
                Ok(After::Reload)
            }),
        Row::new('\u{E7EF}', "Kind of account").text(if user.is_some_and(|user| user.admin) {
            "Administrator"
        } else {
            "Standard user"
        }),
        Row::new('\u{E8B9}', "Picture")
            .group("Picture")
            .about(picture.as_ref().map_or_else(
                || "The first letter of your name".into(),
                |path| path.display().to_string(),
            ))
            .button("Choose", || {
                let kinds = Some(("Pictures", "*.jpg;*.jpeg;*.png;*.bmp;*.webp"));
                let Some(path) = sys::choose("Your picture", kinds)? else {
                    return Ok(After::Stay);
                };
                sys::set_own("launcher", "picture", path)?;
                Ok(After::Reload)
            }),
    ];
    if picture.is_some() {
        rows.push(Row::new('\u{E74D}', "No picture").button("Remove", || {
            config::remove("launcher", "picture")?;
            Ok(After::Reload)
        }));
    }
    rows.push(Row::new('\u{E8D7}', "Sign-in options").group("Related").go(Page::SignIn));
    rows
}

/// Asks for the old one, then for the new one.
fn change_password() -> After {
    After::Ask {
        title: "Your password now".into(),
        hint: "Leave it empty if there is none".into(),
        secret: true,
        answer: std::sync::Arc::new(|old| {
            let old = old.to_owned();
            Ok(After::Ask {
                title: "The new password".into(),
                hint: "New password".into(),
                secret: true,
                answer: std::sync::Arc::new(move |new| {
                    let (me, old, new) =
                        (HSTRING::from(me()), HSTRING::from(&old), HSTRING::from(new));
                    // SAFETY: the strings outlive the call.
                    let code = unsafe { NetUserChangePassword(PCWSTR::null(), &me, &old, &new) };
                    match code {
                        0 => Ok(After::Tell("The password is changed".into())),
                        86 => bail!("The old password is wrong"),
                        2245 => bail!("The new password is too short or too simple"),
                        5 => bail!("Windows does not allow it for this account"),
                        code => bail!("Windows refused (error {code})"),
                    }
                }),
            })
        }),
    }
}

const WINLOGON: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Winlogon";

pub fn sign_in_rows() -> Vec<Row> {
    vec![
        Row::new('\u{E8D7}', "Password")
            .group("Ways to sign in")
            .button("Change", || Ok(change_password())),
        Row::new('\u{E928}', "PIN, face and fingerprint (Windows Hello)")
            .about("Windows sets them up only while explorer.exe is the shell. They keep working"),
        number_choice(
            Row::new('\u{E72E}', "Ask again after being away").group("Away"),
            Hive::User,
            r"Control Panel\Desktop",
            "DelayLockInterval",
            &[
                (0, "Every time"),
                (60, "After 1 minute"),
                (180, "After 3 minutes"),
                (300, "After 5 minutes"),
                (900, "After 15 minutes"),
                (u32::MAX, "Never"),
            ],
            0,
        ),
        Flag::user(WINLOGON, "EnableGoodbye").row(
            Row::new('\u{E702}', "Dynamic lock")
                .about("Locks when your phone goes away. It has to be paired by Bluetooth"),
        ),
        Flag::user(WINLOGON, "RestartApps").row(
            Row::new('\u{E777}', "Open my apps again after signing in")
                .group("After signing in")
                .about("Those that can"),
        ),
        Flag::machine(
            r"SOFTWARE\Policies\Microsoft\Windows\System",
            "BlockUserFromShowingAccountDetailsOnSignin",
        )
        .values(0, 1)
        .on_by_default()
        .row(Row::new('\u{E77B}', "Allow account details on the sign-in screen")),
        Row::new('\u{E72E}', "Lock screen").group("Related").go(Page::LockScreen),
        Row::new('\u{E716}', "Sign in without a password")
            .about("User accounts, the dialog of Windows")
            .open("netplwiz.exe", ""),
    ]
}

fn valid_user(name: &str) -> bool {
    let bad = |sign: char| r#"\/"[]:|<>+=;,?*@"#.contains(sign) || sign.is_control();
    let name = name.trim();
    (1..=20).contains(&name.chars().count()) && !name.chars().any(bad) && !name.ends_with('.')
}

/// The groups have other names in other languages, but always the same number.
fn admin_group() -> String {
    let groups = crate::wmi::list(
        r"ROOT\CIMV2",
        "Win32_Group",
        &["Name"],
        "WHERE LocalAccount=TRUE AND SID='S-1-5-32-544'",
    );
    groups.first().map_or_else(|| "Administrators".into(), |group| group["Name"].clone())
}

pub fn user_rows() -> Vec<Row> {
    let me = me();
    let mut rows = vec![
        Row::new('\u{E710}', "Add an account")
            .group("Other users")
            .about("Its owner chooses the password at the first sign-in")
            .admin()
            .ask("Add", "Name of the new account", "Name", |name| {
                let name = name.trim();
                if !valid_user(name) {
                    bail!("Up to 20 letters, without signs such as / or *");
                }
                admin::ask(&[
                    Task::run(&["net.exe", "user", name, "/add"]),
                    Task::run(&["net.exe", "user", name, "/logonpasswordchg:yes"]),
                ])?;
                Ok(After::Reload)
            }),
    ];
    for user in users() {
        // The ones Windows made for itself.
        let built_in = ["DefaultAccount", "WDAGUtilityAccount", "WsiAccount"];
        if user.name.eq_ignore_ascii_case(&me) || built_in.contains(&user.name.as_str()) {
            continue;
        }
        let title = if user.full_name.is_empty() { &user.name } else { &user.full_name };
        let kind = if user.admin { "Administrator" } else { "Standard user" };
        let state = if user.disabled { ", switched off" } else { "" };
        rows.push(Row::new('\u{E77B}', title).about(format!("{kind}{state}")));
        let (name, again, remove) = (user.name.clone(), user.name.clone(), user.name.clone());
        rows.push(Row::new('\u{E7E8}', format!("{} may sign in", user.name)).admin().switch(
            !user.disabled,
            move |on| {
                let active = if on { "/active:yes" } else { "/active:no" };
                admin::ask(&[Task::run(&["net.exe", "user", &name, active])])
            },
        ));
        rows.push(
            Row::new('\u{E7EF}', format!("{} is an administrator", user.name)).admin().switch(
                user.admin,
                move |on| {
                    let verb = if on { "/add" } else { "/delete" };
                    let group = admin_group();
                    admin::ask(&[Task::run(&["net.exe", "localgroup", &group, &again, verb])])
                },
            ),
        );
        // Administrator and Guest cannot be removed.
        if !["Administrator", "Guest"].contains(&user.name.as_str()) {
            rows.push(Row::new('\u{E74D}', format!("Remove {}", user.name)).admin().confirm(
                "Remove",
                &format!("Remove the account {}?", user.name),
                "It cannot sign in any more. Its files stay in C:\\Users.",
                move || {
                    admin::ask(&[Task::run(&["net.exe", "user", &remove, "/delete"])])?;
                    Ok(After::Reload)
                },
            ));
        }
    }
    rows.push(Row::new('\u{E716}', "User accounts").group("More").open("netplwiz.exe", ""));
    rows
}

pub fn backup_rows() -> Vec<Row> {
    let program =
        std::env::var("LOCALAPPDATA").unwrap_or_default() + r"\Microsoft\OneDrive\OneDrive.exe";
    let shared =
        std::env::var("ProgramFiles").unwrap_or_default() + r"\Microsoft OneDrive\OneDrive.exe";
    let drive = [program, shared].into_iter().find(|file| PathBuf::from(file).is_file());
    let folder = Hive::User.text(r"Software\Microsoft\OneDrive", "UserFolder");
    let mut rows = vec![
        match drive {
            Some(program) => Row::new('\u{E753}', "OneDrive")
                .about(folder.map_or_else(
                    || "Not signed in".to_owned(),
                    |folder| format!("Keeps {folder} in the cloud"),
                ))
                .open(&program, "/settings"),
            None => Row::new('\u{E753}', "OneDrive").text("Not installed"),
        }
        .group("Files"),
    ];
    rows.push(
        Row::new('\u{E81C}', "File History")
            .about("Copies of your files on another drive")
            .open("control.exe", "/name Microsoft.FileHistory"),
    );
    rows.push(
        Row::new('\u{E777}', "Backup and Restore")
            .about("A picture of the whole system")
            .open("sdclt.exe", ""),
    );
    const SYNC: &str = r"Software\Microsoft\Windows\CurrentVersion\SettingSync\Groups";
    let groups = [
        ("Accounts, Wi-Fi networks and passwords", "Credentials"),
        ("Language preferences and dictionary", "Language"),
        ("Other settings of Windows", "Windows"),
        ("Accessibility", "Accessibility"),
    ];
    for (index, (title, name)) in groups.into_iter().enumerate() {
        let row = Flag::user(&format!(r"{SYNC}\{name}"), "Enabled")
            .on_by_default()
            .row(Row::new('\u{E895}', title));
        rows.push(if index == 0 { row.group("Remember with a Microsoft account") } else { row });
    }
    rows
}

pub fn work_rows() -> Vec<Row> {
    let said = sys::run("dsregcmd.exe", &["/status"]).unwrap_or_default();
    let is = |name: &str| {
        said.lines().any(|line| {
            line.split_once(':')
                .is_some_and(|(key, value)| key.trim() == name && value.trim() == "YES")
        })
    };
    let state = |on: bool| if on { "Yes" } else { "No" };
    vec![
        Row::new('\u{E821}', "Belongs to a domain")
            .group("This computer")
            .text(state(is("DomainJoined"))),
        Row::new('\u{E753}', "Belongs to Microsoft Entra ID").text(state(is("AzureAdJoined"))),
        Row::new('\u{E77B}', "A work account is added").text(state(is("WorkplaceJoined"))),
        Row::new('\u{E821}', "Join a domain or workgroup").open("sysdm.cpl", ""),
        Row::new('\u{E9D9}', "Management log files").group("More").admin().button("Export", || {
            let folder = r"C:\Users\Public\Documents\MDMDiagnostics";
            admin::ask(&[Task::run(&["mdmdiagnosticstool.exe", "-out", folder])])?;
            super::system::open_folder(std::path::Path::new(folder))
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_accounts() {
        for good in ["Ali", "علي", "Anna Maria", "a.b"] {
            assert!(valid_user(good), "{good}");
        }
        for bad in ["", "a/b", "x*", "a.", "123456789012345678901"] {
            assert!(!valid_user(bad), "{bad}");
        }
    }

    #[test]
    fn i_am_one_of_the_users() {
        let me = me();
        assert!(users().iter().any(|user| user.name.eq_ignore_ascii_case(&me)));
    }
}
