//! What only an administrator may change. A second copy of this program does it, after Windows
//! has asked, and ends at once.

use std::{os::windows::process::CommandExt, process::Command};

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_CANCELLED},
        System::{
            Registry::HKEY_LOCAL_MACHINE,
            Threading::{CREATE_NO_WINDOW, GetExitCodeProcess, INFINITE, WaitForSingleObject},
        },
        UI::{
            Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
            WindowsAndMessaging::SW_HIDE,
        },
    },
    core::{HSTRING, PCWSTR, w},
};

use crate::{pages, sys};

/// One thing to do. All of a list need only one question.
#[derive(Debug, Clone, PartialEq)]
pub enum Task {
    /// Key below `HKEY_LOCAL_MACHINE`, name, value.
    Number(String, String, u32),
    Text(String, String, String),
    Delete(String, String),
    /// A program in System32 with its arguments.
    Run(Vec<String>),
    Rename(String),
    /// Empties a folder of temporary files.
    Clean(String),
    /// Arguments for the command line tool of Microsoft Defender.
    Defender(String),
    /// Sets the clock, as `2026-12-25 14:30` in local time.
    Clock(String),
    /// The id of a network, and `private` or `public`.
    Network(String, String),
}

const SEPARATOR: &str = "+++";

impl Task {
    pub fn number(key: &str, name: &str, value: u32) -> Self {
        Self::Number(key.into(), name.into(), value)
    }

    pub fn text(key: &str, name: &str, value: &str) -> Self {
        Self::Text(key.into(), name.into(), value.into())
    }

    pub fn run(words: &[&str]) -> Self {
        Self::Run(words.iter().map(|word| (*word).to_owned()).collect())
    }

    fn words(&self) -> Vec<String> {
        match self {
            Self::Number(key, name, value) => {
                vec!["number".into(), key.clone(), name.clone(), value.to_string()]
            }
            Self::Text(key, name, value) => {
                vec!["text".into(), key.clone(), name.clone(), value.clone()]
            }
            Self::Delete(key, name) => vec!["delete".into(), key.clone(), name.clone()],
            Self::Run(words) => std::iter::once("run".into()).chain(words.clone()).collect(),
            Self::Rename(name) => vec!["rename".into(), name.clone()],
            Self::Clean(folder) => vec!["clean".into(), folder.clone()],
            Self::Defender(words) => vec!["defender".into(), words.clone()],
            Self::Clock(text) => vec!["clock".into(), text.clone()],
            Self::Network(id, kind) => vec!["network".into(), id.clone(), kind.clone()],
        }
    }

    fn parse(words: &[String]) -> Option<Self> {
        Some(match (words.first()?.as_str(), &words[1..]) {
            ("number", [key, name, value]) => {
                Self::Number(key.clone(), name.clone(), value.parse().ok()?)
            }
            ("text", [key, name, value]) => Self::Text(key.clone(), name.clone(), value.clone()),
            ("delete", [key, name]) => Self::Delete(key.clone(), name.clone()),
            ("run", words) if !words.is_empty() => Self::Run(words.to_vec()),
            ("rename", [name]) => Self::Rename(name.clone()),
            ("clean", [folder]) => Self::Clean(folder.clone()),
            ("defender", [words]) => Self::Defender(words.clone()),
            ("clock", [text]) => Self::Clock(text.clone()),
            ("network", [id, kind]) => Self::Network(id.clone(), kind.clone()),
            _ => return None,
        })
    }

    fn carry_out(&self) -> Result<()> {
        match self {
            Self::Number(key, name, value) => {
                sys::set_number(HKEY_LOCAL_MACHINE, key, name, *value)
            }
            Self::Text(key, name, value) => sys::set_text(HKEY_LOCAL_MACHINE, key, name, value),
            Self::Delete(key, name) => sys::delete_value(HKEY_LOCAL_MACHINE, key, name),
            Self::Run(words) => {
                let folder = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
                let output = Command::new(format!(r"{folder}\System32\{}", words[0]))
                    .args(&words[1..])
                    .creation_flags(CREATE_NO_WINDOW.0)
                    .output()?;
                // 3010: done, but Windows has to restart.
                if !output.status.success() && output.status.code() != Some(3010) {
                    let said = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                    bail!("{}: {:?} {said}", words[0], output.status.code());
                }
                Ok(())
            }
            Self::Rename(name) => sys::rename_computer(name),
            Self::Clean(folder) => pages::clean_as_admin(folder),
            Self::Clock(text) => pages::set_clock(text),
            Self::Network(id, kind) => pages::trust_network(id, kind == "private"),
            Self::Defender(words) => {
                let folder = std::env::var("ProgramFiles")?;
                let status = Command::new(format!(r"{folder}\Windows Defender\MpCmdRun.exe"))
                    .args(words.split(' '))
                    .creation_flags(CREATE_NO_WINDOW.0)
                    .status()?;
                // 2: it has found something, and shows it itself.
                if !status.success() && status.code() != Some(2) {
                    bail!("Microsoft Defender said {:?}", status.code());
                }
                Ok(())
            }
        }
    }
}

/// Puts one argument in quotes the way programs take it apart again.
fn quote(word: &str) -> String {
    let mut quoted = String::from("\"");
    let mut slashes = 0;
    for sign in word.chars() {
        if sign == '\\' {
            slashes += 1;
            continue;
        }
        // Backslashes only mean something in front of a quote.
        let count = if sign == '"' { slashes * 2 + 1 } else { slashes };
        quoted.extend(std::iter::repeat_n('\\', count));
        slashes = 0;
        quoted.push(sign);
    }
    quoted.extend(std::iter::repeat_n('\\', slashes * 2));
    quoted.push('"');
    quoted
}

/// Asks for permission and waits until everything is done.
pub fn ask(tasks: &[Task]) -> Result<()> {
    let mut words = vec!["--admin".to_owned()];
    for (index, task) in tasks.iter().enumerate() {
        if index > 0 {
            words.push(SEPARATOR.into());
        }
        words.extend(task.words());
    }
    let arguments: Vec<String> = words.iter().map(|word| quote(word)).collect();
    let program = HSTRING::from(std::env::current_exe()?.as_path());
    let arguments = HSTRING::from(arguments.join(" "));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(program.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    let mut code = 0;
    // SAFETY: the structure and its strings outlive the call. The handle is ours and closed once.
    unsafe {
        if let Err(error) = ShellExecuteExW(&mut info) {
            if error.code() == ERROR_CANCELLED.to_hresult() {
                bail!("Windows did not get the permission");
            }
            return Err(error.into());
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let known = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        known?;
    }
    if code != 0 {
        bail!("Windows refused. Details are in the log");
    }
    Ok(())
}

/// The other side: carries out what [`ask`] has put on the command line.
pub fn carry_out(words: &[String]) -> Result<()> {
    for words in words.split(|word| word == SEPARATOR) {
        let task = Task::parse(words).with_context(|| format!("unknown task {words:?}"))?;
        tracing::info!(?task, "as administrator");
        task.carry_out().with_context(|| format!("{task:?}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasks_survive_the_command_line() {
        for task in [
            Task::number(r"SYSTEM\A b", "x", 7),
            Task::text(r"SOFTWARE\X", "Path", r#"C:\a "b"\"#),
            Task::Delete("k".into(), "n".into()),
            Task::run(&["netsh.exe", "int", "ip", "reset"]),
            Task::Rename("PC-1".into()),
            Task::Network("{1-2}".into(), "private".into()),
        ] {
            assert_eq!(Task::parse(&task.words()), Some(task));
        }
        assert_eq!(Task::parse(&["run".into()]), None);
        assert_eq!(Task::parse(&["format".into(), "C:".into()]), None);
    }

    #[test]
    fn quoting() {
        assert_eq!(quote(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(quote(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote(""), r#""""#);
    }
}
