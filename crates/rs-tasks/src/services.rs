//! Windows services: what they are, and starting and stopping them.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{ERROR_SERVICE_NOT_ACTIVE, WIN32_ERROR},
        System::Services::{
            CloseServiceHandle, ControlService, ENUM_SERVICE_STATUS_PROCESSW,
            EnumServicesStatusExW, OpenSCManagerW, OpenServiceW, QUERY_SERVICE_CONFIGW,
            QueryServiceConfig2W, QueryServiceConfigW, QueryServiceStatusEx, SC_ENUM_PROCESS_INFO,
            SC_HANDLE, SC_MANAGER_CONNECT, SC_MANAGER_ENUMERATE_SERVICE, SC_STATUS_PROCESS_INFO,
            SERVICE_CONFIG_DESCRIPTION, SERVICE_CONTROL_STOP, SERVICE_DESCRIPTIONW,
            SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START,
            SERVICE_STATE_ALL, SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE,
            SERVICE_STATUS_PROCESS, SERVICE_STOP, SERVICE_STOPPED, SERVICE_WIN32, StartServiceW,
        },
    },
    core::{HSTRING, PCWSTR, Result},
};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Service {
    pub name: String,
    /// The readable name, which Windows shows as the description.
    pub title: String,
    pub description: String,
    /// Which services share its process.
    pub group: String,
    /// 0 if it does not run.
    pub pid: u32,
    pub state: State,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    #[default]
    Stopped,
    Starting,
    Stopping,
    Running,
    Resuming,
    Pausing,
    Paused,
}

impl State {
    fn new(state: SERVICE_STATUS_CURRENT_STATE) -> Self {
        match state.0 {
            2 => Self::Starting,
            3 => Self::Stopping,
            4 => Self::Running,
            5 => Self::Resuming,
            6 => Self::Pausing,
            7 => Self::Paused,
            _ => Self::Stopped,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Stopped => "Stopped",
            Self::Starting => "Starting",
            Self::Stopping => "Stopping",
            Self::Running => "Running",
            Self::Resuming => "Resuming",
            Self::Pausing => "Pausing",
            Self::Paused => "Paused",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Start,
    Stop,
    Restart,
}

struct Handle(SC_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: opened by us, closed once.
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

/// Reads all services. Remembers what does not change.
#[derive(Default)]
pub struct Reader {
    manager: Option<Handle>,
    /// Description and group by name.
    known: HashMap<String, (String, String)>,
    buffer: Vec<u64>,
}

fn manager() -> Result<Handle> {
    let access = SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE;
    // SAFETY: no strings are passed; the handle is closed by `Drop`.
    unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), access) }.map(Handle)
}

fn bytes(buffer: &mut [u64]) -> &mut [u8] {
    // SAFETY: the same memory, seen as bytes, which have no alignment and no invalid values.
    unsafe { std::slice::from_raw_parts_mut(buffer.as_mut_ptr().cast(), size_of_val(buffer)) }
}

impl Reader {
    pub fn read(&mut self) -> Vec<Service> {
        match self.try_read() {
            Ok(services) => services,
            Err(error) => {
                tracing::warn!(%error, "cannot list the services");
                Vec::new()
            }
        }
    }

    fn try_read(&mut self) -> Result<Vec<Service>> {
        if self.manager.is_none() {
            self.manager = Some(manager()?);
        }
        let Some(manager) = &self.manager else { return Ok(Vec::new()) };
        self.buffer.resize(self.buffer.len().max(32 * 1024), 0);
        let mut count = 0;
        loop {
            let mut missing = 0;
            // SAFETY: the buffer comes with its size, and has the alignment of the entries.
            let result = unsafe {
                EnumServicesStatusExW(
                    manager.0,
                    SC_ENUM_PROCESS_INFO,
                    SERVICE_WIN32,
                    SERVICE_STATE_ALL,
                    Some(bytes(&mut self.buffer)),
                    &mut missing,
                    &mut count,
                    None,
                    PCWSTR::null(),
                )
            };
            match result {
                Ok(()) => break,
                // More services than expected.
                Err(_) if missing > 0 => {
                    let size = self.buffer.len() + missing as usize / 8 + 1024;
                    self.buffer.resize(size, 0);
                }
                Err(error) => return Err(error),
            }
        }
        let start = self.buffer.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>();
        // SAFETY: Windows wrote `count` entries at the start of the buffer. Their strings are in
        // the same buffer.
        let entries = unsafe { std::slice::from_raw_parts(start, count as usize) };
        let mut services = Vec::with_capacity(entries.len());
        for entry in entries {
            // SAFETY: as above.
            let (name, title) = unsafe {
                (
                    String::from_utf16_lossy(entry.lpServiceName.as_wide()),
                    String::from_utf16_lossy(entry.lpDisplayName.as_wide()),
                )
            };
            let (description, group) =
                self.known.entry(name.clone()).or_insert_with(|| facts(manager, &name)).clone();
            services.push(Service {
                name,
                title,
                description,
                group,
                pid: entry.ServiceStatusProcess.dwProcessId,
                state: State::new(entry.ServiceStatusProcess.dwCurrentState),
            });
        }
        Ok(services)
    }
}

fn facts(manager: &Handle, name: &str) -> (String, String) {
    let name = HSTRING::from(name);
    let mut buffer = vec![0u64; 1024];
    let mut missing = 0;
    let size = size_of_val(buffer.as_slice()) as u32;
    // SAFETY: buffers come with their sizes and are aligned. Strings point into the buffer and
    // are copied before it is used again.
    unsafe {
        let Ok(service) = OpenServiceW(manager.0, &name, SERVICE_QUERY_CONFIG) else {
            return Default::default();
        };
        let service = Handle(service);
        let config = buffer.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
        let command = match QueryServiceConfigW(service.0, Some(config), size, &mut missing) {
            Ok(()) if !(*config).lpBinaryPathName.is_null() => {
                String::from_utf16_lossy((*config).lpBinaryPathName.as_wide())
            }
            _ => String::new(),
        };
        let kind = SERVICE_CONFIG_DESCRIPTION;
        let result = QueryServiceConfig2W(service.0, kind, Some(bytes(&mut buffer)), &mut missing);
        let text = (*buffer.as_ptr().cast::<SERVICE_DESCRIPTIONW>()).lpDescription;
        let description = if result.is_ok() && !text.is_null() {
            String::from_utf16_lossy(text.as_wide())
        } else {
            String::new()
        };
        (description, group_in(&command))
    }
}

/// `C:\Windows\system32\svchost.exe -k netsvcs -p` belongs to "netsvcs".
fn group_in(command: &str) -> String {
    let mut words = command.split_whitespace().skip_while(|word| !word.eq_ignore_ascii_case("-k"));
    words.nth(1).unwrap_or_default().trim_matches('"').to_owned()
}

/// Starts or stops a service, and waits until it has. Usually needs administrator rights.
pub fn change(name: &str, change: Change) -> Result<()> {
    let manager = manager()?;
    let access = SERVICE_QUERY_STATUS
        | if change == Change::Stop { SERVICE_STOP } else { SERVICE_START }
        | if change == Change::Restart { SERVICE_STOP } else { 0 };
    // SAFETY: the string outlives the call; the handle is closed by `Drop`.
    let service = unsafe { OpenServiceW(manager.0, &HSTRING::from(name), access) }.map(Handle)?;
    if change != Change::Start {
        let mut status = SERVICE_STATUS::default();
        // SAFETY: a valid out-pointer.
        match unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut status) } {
            Err(error) if error.code() != ERROR_SERVICE_NOT_ACTIVE.to_hresult() => {
                return Err(error);
            }
            _ => wait_for(&service, SERVICE_STOPPED)?,
        }
    }
    if change != Change::Stop {
        // SAFETY: no arguments are passed.
        unsafe { StartServiceW(service.0, None)? };
        wait_for(&service, SERVICE_RUNNING)?;
    }
    Ok(())
}

fn wait_for(service: &Handle, wanted: SERVICE_STATUS_CURRENT_STATE) -> Result<()> {
    const TIMEOUT: WIN32_ERROR = WIN32_ERROR(1053);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(30) {
        let mut buffer = [0u64; 8];
        let mut missing = 0;
        // SAFETY: the buffer comes with its size, and is larger than the structure.
        let state = unsafe {
            let out = Some(bytes(&mut buffer));
            QueryServiceStatusEx(service.0, SC_STATUS_PROCESS_INFO, out, &mut missing)?;
            (*buffer.as_ptr().cast::<SERVICE_STATUS_PROCESS>()).dwCurrentState
        };
        if state == wanted {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(TIMEOUT.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_in_commands() {
        assert_eq!(group_in(r"C:\Windows\system32\svchost.exe -k netsvcs -p"), "netsvcs");
        assert_eq!(group_in(r#""C:\Program Files\x.exe" --run"#), "");
    }

    #[test]
    fn services_of_this_computer() {
        let services = Reader::default().read();
        let logs = services.iter().find(|service| service.name == "EventLog").unwrap();
        assert!(services.len() > 50 && logs.state == State::Running && logs.pid > 0);
        assert!(!logs.title.is_empty() && !logs.description.is_empty(), "{logs:?}");
        assert!(logs.group.to_lowercase().starts_with("localservice"), "{logs:?}");
    }
}
