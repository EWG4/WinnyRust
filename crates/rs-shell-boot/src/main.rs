//! The session supervisor. Registered as the Windows shell, or run beside explorer.exe with
//! `--dry-run`.

#![windows_subsystem = "windows"]

mod autorun;
mod borrow;
mod child;
mod console;
mod install;
mod job;
mod policy;
mod recovery;
mod registry;
mod setup;
mod supervisor;
mod update;

use std::{process::ExitCode, time::Duration};

use anyhow::{Context, bail};
use rs_ipc::{
    IpcError, client,
    config::Config,
    logging,
    pipe::pipe_name,
    protocol::{ComponentState, Event, Request, RunMode},
};

const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

const HELP: &str = "\
rs-shell-boot: rs-shell session supervisor

  (no option)          Run as the session's shell. Refused while explorer.exe is the shell.
  --start              Take the place of explorer.exe now, without signing out.
  --skip-autorun       The same as without an option, without starting the startup programs.
  --dry-run            Run beside explorer.exe. Changes nothing permanent.
  --install            Copy rs-shell to %LOCALAPPDATA%\\Programs and add it to Start and to
                       Settings > Apps. explorer.exe stays the shell. Same as install.exe.
  --uninstall          Undo that, and make explorer.exe the shell again.
  --update             Fetch a newer version if there is one. The next start uses it.
  --restart            Start the running rs-shell again. Open programs stay.
  --install-hkcu       Make rs-shell the shell of this user at the next sign-in. Only in a
                       virtual machine, unless --not-a-vm is added.
  --sign-in-on         Use rs-shell from the next sign-in on. Settings > WinnyRust does this.
  --sign-in-off        Use explorer.exe again from the next sign-in on. Nothing is ended now.
  --list-autorun       Show the startup programs, without starting them.
  --panic, --restore   Stop rs-shell, make explorer.exe the shell again and start it.
  --borrow-explorer [WHAT]
                       Let explorer.exe be the shell for a while, with our bar beside it, and
                       open WHAT. The next sign-in is rs-shell again.
  --come-back          End that: rs-shell becomes the shell again.
  --status             Show what a running supervisor is doing.
  --reload             Make a running supervisor re-read config.toml.
  --help               Show this text.

Emergency hotkey while running: Ctrl+Alt+Shift+Backspace (same as --panic).";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        [] => run(RunMode::Shell, true),
        ["--skip-autorun"] => run(RunMode::Shell, false),
        ["--start"] => switch(borrow::take_place),
        ["--dry-run"] => run(RunMode::DryRun, false),
        ["--install-hkcu"] => install_command(false),
        ["--install-hkcu", "--not-a-vm"] => install_command(true),
        ["--sign-in-on"] => install_command(true),
        ["--sign-in-off"] => setup_command(install::remove),
        ["--install"] => {
            setup_command(|| Ok(format!("installed in {}", setup::install()?.display())))
        }
        ["--uninstall"] => setup_command(setup::uninstall),
        ["--update"] => setup_command(update::update),
        ["--restart"] => setup_command(update::restart),
        ["--list-autorun"] => {
            console::print(&autorun::describe());
            Ok(())
        }
        ["--panic" | "--restore"] => panic_command(),
        ["--borrow-explorer"] => switch(|| borrow::borrow(None)),
        ["--borrow-explorer", what] => switch(|| borrow::borrow(Some(what))),
        ["--come-back"] => switch(borrow::come_back),
        ["--status"] => status(),
        ["--reload"] => reload(),
        ["--help" | "-h" | "/?"] => {
            console::print(HELP);
            Ok(())
        }
        _ => {
            console::print(HELP);
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            console::print(&format!("error: {error:#}"));
            ExitCode::FAILURE
        }
    }
}

fn setup_command(action: impl FnOnce() -> anyhow::Result<String>) -> anyhow::Result<()> {
    start_logging(&Config::default());
    let summary = action()?;
    tracing::info!("{summary}");
    console::print(&summary);
    Ok(())
}

fn install_command(outside_vm: bool) -> anyhow::Result<()> {
    start_logging(&Config::default());
    let summary = install::install(outside_vm)?;
    tracing::info!("installed as the shell of this user");
    console::print(&summary);
    Ok(())
}

fn run(mode: RunMode, autorun: bool) -> anyhow::Result<()> {
    // A broken config must never stop the shell from starting.
    let (config, problem) = match Config::load() {
        Ok(config) => (config, None),
        Err(error) => (Config::default(), Some(error)),
    };
    start_logging(&config);
    if let Some(error) = problem {
        tracing::warn!(%error, "using the default configuration");
    }
    let argument: &[&str] = match (mode, autorun) {
        (RunMode::DryRun, _) => &["--dry-run"],
        (RunMode::Shell, true) => &[],
        (RunMode::Shell, false) => &["--skip-autorun"],
    };
    if update::apply(argument) {
        return Ok(());
    }
    supervisor::run(mode, autorun)
}

/// Neither the shell nor recovery may fail because a log file could not be opened.
fn start_logging(config: &Config) {
    if let Err(error) = logging::init("rs-shell-boot", config.log_level) {
        console::print(&format!("warning: no log file: {error}"));
    }
}

fn panic_command() -> anyhow::Result<()> {
    start_logging(&Config::default());
    let summary = recovery::panic_command()?;
    console::print(&summary);
    Ok(())
}

fn switch(action: impl FnOnce() -> anyhow::Result<()>) -> anyhow::Result<()> {
    start_logging(&Config::load().unwrap_or_default());
    action()
}

/// Asks whichever supervisor is running in this session.
fn ask(request: &Request) -> anyhow::Result<client::Reply> {
    for mode in [RunMode::Shell, RunMode::DryRun] {
        match client::request(&pipe_name(mode)?, request, REPLY_TIMEOUT) {
            Err(IpcError::Disconnected) => {}
            reply => return reply.context("the supervisor did not answer"),
        }
    }
    bail!("rs-shell-boot is not running in this session")
}

fn reload() -> anyhow::Result<()> {
    // Report mistakes here, where the user can see them, instead of only in the log.
    Config::load()?;
    match ask(&Request::ReloadConfig)?.event {
        Event::Ack => console::print("configuration reloaded"),
        other => bail!("unexpected reply: {other:?}"),
    }
    Ok(())
}

fn status() -> anyhow::Result<()> {
    let reply = ask(&Request::GetStatus)?;
    let Event::Status { mode, components } = reply.event else {
        bail!("unexpected reply: {:?}", reply.event);
    };
    let mut text = format!("rs-shell-boot  pid {}  mode {}", reply.server_pid, mode.as_arg());
    for status in components {
        let state = match (status.state, status.pid) {
            (ComponentState::Running, Some(pid)) => format!("running, pid {pid}"),
            (ComponentState::Running, None) => "running".to_owned(),
            (ComponentState::Idle, _) => "not running".to_owned(),
            (ComponentState::Disabled, _) => "given up after too many crashes".to_owned(),
            (ComponentState::WaitingToRestart { delay_ms }, _) => {
                format!("restarting after {delay_ms} ms")
            }
        };
        text += &format!(
            "\n{:?}: {state}, {} recent crash(es)",
            status.component, status.recent_crashes
        );
    }
    console::print(&text);
    Ok(())
}
