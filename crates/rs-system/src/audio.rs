//! The volume of the current output device, through WASAPI.

use std::{cell::RefCell, ffi::c_void};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, PROPERTYKEY, S_OK, WPARAM},
        Media::Audio::{
            AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_SHAREMODE_SHARED, AUDIO_VOLUME_NOTIFICATION_DATA,
            AudioSessionStateExpired, DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATE_DISABLED,
            DEVICE_STATE_UNPLUGGED, EDataFlow, ERole,
            Endpoints::{
                IAudioEndpointVolume, IAudioEndpointVolumeCallback,
                IAudioEndpointVolumeCallback_Impl, IAudioMeterInformation,
            },
            IAudioClient, IAudioSessionControl2, IAudioSessionManager2, IMMDevice,
            IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl,
            ISimpleAudioVolume, MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eCapture,
            eCommunications, eConsole, eMultimedia, eRender,
        },
        Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE,
        System::Com::{
            CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ,
            StructuredStorage::{PROPVARIANT, PropVariantToStringAlloc},
        },
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::{GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, PWSTR, Result, implement},
};

/// `PKEY_Device_FriendlyName`, such as "Speakers (Realtek Audio)".
const DEVICE_NAME: PROPERTYKEY =
    PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Volume {
    /// 0 to 1.
    pub level: f32,
    pub muted: bool,
}

impl Volume {
    pub fn percent(self) -> u32 {
        (self.level * 100.0).round() as u32
    }

    pub fn glyph(self) -> char {
        match self.percent() {
            _ if self.muted => '\u{E74F}',
            0 => '\u{E992}',
            1..=33 => '\u{E993}',
            34..=66 => '\u{E994}',
            _ => '\u{E995}',
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub current: bool,
    /// Not disabled and plugged in.
    pub active: bool,
}

struct Endpoint {
    volume: IAudioEndpointVolume,
    callback: IAudioEndpointVolumeCallback,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        // SAFETY: registered in `open`, undone once.
        let _ = unsafe { self.volume.UnregisterControlChangeNotify(&self.callback) };
    }
}

/// Windows reports changes made elsewhere, so nothing is polled.
pub struct Audio {
    devices: IMMDeviceEnumerator,
    notices: IMMNotificationClient,
    endpoint: RefCell<Option<Endpoint>>,
    target: Target,
}

#[derive(Clone, Copy)]
struct Target {
    window: isize,
    volume_changed: u32,
    device_changed: u32,
}

impl Target {
    fn post(self, message: u32) {
        // SAFETY: posting from another thread is allowed; no pointers are passed.
        let _ = unsafe {
            let window = HWND(self.window as *mut c_void);
            PostMessageW(Some(window), message, WPARAM(0), LPARAM(0))
        };
    }
}

impl Audio {
    /// Needs COM. After `device_changed` the owner has to call [`Self::reopen`].
    pub fn start(window: HWND, volume_changed: u32, device_changed: u32) -> Result<Self> {
        let target = Target { window: window.0 as isize, volume_changed, device_changed };
        // SAFETY: plain COM calls; the client is unregistered in `Drop`.
        let (devices, notices) = unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let notices: IMMNotificationClient = DeviceNotices(target).into();
            devices.RegisterEndpointNotificationCallback(&notices)?;
            (devices, notices)
        };
        let audio = Self { devices, notices, endpoint: RefCell::default(), target };
        audio.reopen();
        Ok(audio)
    }

    /// Follows the default device.
    pub fn reopen(&self) {
        let opened = self.open();
        if let Err(error) = &opened {
            tracing::debug!(%error, "no sound output");
        }
        self.endpoint.replace(opened.ok());
    }

    fn open(&self) -> Result<Endpoint> {
        // SAFETY: plain COM calls with valid arguments.
        unsafe {
            let device = self.devices.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
            let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
            let callback: IAudioEndpointVolumeCallback = VolumeNotices(self.target).into();
            volume.RegisterControlChangeNotify(&callback)?;
            Ok(Endpoint { volume, callback })
        }
    }

    fn with<R>(&self, call: impl FnOnce(&IAudioEndpointVolume) -> Result<R>) -> Option<R> {
        let endpoint = self.endpoint.borrow();
        call(&endpoint.as_ref()?.volume)
            .inspect_err(|error| tracing::warn!(%error, "the sound device did not respond"))
            .ok()
    }

    /// `None` without a sound output.
    pub fn volume(&self) -> Option<Volume> {
        // SAFETY: the interface is alive.
        self.with(|volume| unsafe {
            Ok(Volume {
                level: volume.GetMasterVolumeLevelScalar()?,
                muted: volume.GetMute()?.as_bool(),
            })
        })
    }

    /// Also unmutes, as in Windows, unless the level is 0.
    pub fn set_level(&self, level: f32) {
        // SAFETY: the interface is alive; a null context is allowed.
        self.with(|volume| unsafe {
            volume.SetMasterVolumeLevelScalar(level.clamp(0.0, 1.0), std::ptr::null())?;
            volume.SetMute(level <= 0.0, std::ptr::null())
        });
    }

    /// In steps of two percent.
    pub fn step(&self, notches: f32) {
        if let Some(volume) = self.volume() {
            let percent = (volume.level * 100.0 / 2.0).round() * 2.0 + notches * 2.0;
            self.set_level(percent / 100.0);
        }
    }

    pub fn toggle_mute(&self) {
        // SAFETY: as in `set_level`.
        self.with(|volume| unsafe {
            volume.SetMute(!volume.GetMute()?.as_bool(), std::ptr::null())
        });
    }

    pub fn list(&self) -> Vec<Device> {
        self.try_list()
            .inspect_err(|error| tracing::warn!(%error, "cannot list the sound devices"))
            .unwrap_or_default()
    }

    fn try_list(&self) -> Result<Vec<Device>> {
        // SAFETY: this object could not exist without COM.
        unsafe { list_devices(&self.devices, eRender, DEVICE_STATE_ACTIVE) }
    }

    /// Makes a device the default for everything.
    pub fn select(&self, id: &str) -> Result<()> {
        select_device(id)
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        // SAFETY: registered in `start`, undone once.
        let _ = unsafe { self.devices.UnregisterEndpointNotificationCallback(&self.notices) };
    }
}

/// Every device that plays, or that records with `input`.
pub fn devices(input: bool) -> Result<Vec<Device>> {
    devices_in(input, DEVICE_STATE_ACTIVE)
}

/// Also those that are switched off or not plugged in.
pub fn all_devices(input: bool) -> Result<Vec<Device>> {
    let states = DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_DISABLED.0 | DEVICE_STATE_UNPLUGGED.0;
    devices_in(input, DEVICE_STATE(states))
}

fn devices_in(input: bool, states: DEVICE_STATE) -> Result<Vec<Device>> {
    let flow = if input { eCapture } else { eRender };
    // SAFETY: plain COM calls with valid arguments.
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        list_devices(&all, flow, states)
    }
}

fn volume_of(id: &str) -> Result<IAudioEndpointVolume> {
    // SAFETY: plain COM calls; the string outlives them.
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        all.GetDevice(&HSTRING::from(id))?.Activate(CLSCTX_ALL, None)
    }
}

pub fn device_volume(id: &str) -> Result<Volume> {
    let volume = volume_of(id)?;
    // SAFETY: the interface is alive.
    unsafe {
        Ok(Volume {
            level: volume.GetMasterVolumeLevelScalar()?,
            muted: volume.GetMute()?.as_bool(),
        })
    }
}

pub fn set_device_level(id: &str, level: f32) -> Result<()> {
    // SAFETY: the interface is alive; a null context is allowed.
    unsafe { volume_of(id)?.SetMasterVolumeLevelScalar(level.clamp(0.0, 1.0), std::ptr::null()) }
}

pub fn mute_device(id: &str, muted: bool) -> Result<()> {
    // SAFETY: the interface is alive; a null context is allowed.
    unsafe { volume_of(id)?.SetMute(muted, std::ptr::null()) }
}

/// Makes a device the default for everything.
pub fn select_device(id: &str) -> Result<()> {
    let id = HSTRING::from(id);
    // SAFETY: the interface is the one Windows' own sound settings use. It is undocumented,
    // but unchanged since Windows 7. The string outlives the calls.
    unsafe {
        let policy: IPolicyConfig = CoCreateInstance(&POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)?;
        for role in [eConsole, eMultimedia, eCommunications] {
            policy.set_default_endpoint(PCWSTR(id.as_ptr()), role).ok()?;
        }
    }
    Ok(())
}

fn policy() -> Result<IPolicyConfig> {
    // SAFETY: a plain COM call.
    unsafe { CoCreateInstance(&POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) }
}

/// Lets programs use a device, or hides it from them.
pub fn enable_device(id: &str, enabled: bool) -> Result<()> {
    let id = HSTRING::from(id);
    // SAFETY: the string outlives the call.
    unsafe { policy()?.set_endpoint_visibility(PCWSTR(id.as_ptr()), enabled.into()).ok() }
}

const DESCRIPTION: PROPERTYKEY = PROPERTYKEY { fmtid: DEVICE_NAME.fmtid, pid: 2 };
/// `PKEY_AudioEndpoint_Disable_SysFx`
const NO_EFFECTS: PROPERTYKEY =
    PROPERTYKEY { fmtid: GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e), pid: 5 };
/// Whether one program may have the device for itself.
const EXCLUSIVE: PROPERTYKEY =
    PROPERTYKEY { fmtid: GUID::from_u128(0xb3f8fa53_0004_438e_9003_51a46e139bfc), pid: 3 };

fn property(id: &str, key: &PROPERTYKEY) -> Option<PROPVARIANT> {
    // SAFETY: plain COM calls; the string outlives them.
    unsafe {
        let all: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let store = all.GetDevice(&HSTRING::from(id)).ok()?.OpenPropertyStore(STGM_READ).ok()?;
        store.GetValue(key).ok()
    }
}

fn set_property(id: &str, key: &PROPERTYKEY, value: &PROPVARIANT) -> Result<()> {
    let id = HSTRING::from(id);
    // SAFETY: all pointers are valid for the call.
    unsafe { policy()?.set_property_value(PCWSTR(id.as_ptr()), 0, key, value).ok() }
}

/// The part of the name the user can change, such as "Speakers".
pub fn short_name(id: &str) -> Option<String> {
    let value = property(id, &DESCRIPTION)?;
    // SAFETY: the value is alive; the text is ours to free.
    unsafe { PropVariantToStringAlloc(&value) }.ok().map(take_string)
}

pub fn rename_device(id: &str, name: &str) -> Result<()> {
    set_property(id, &DESCRIPTION, &PROPVARIANT::from(name))
}

pub fn has_effects(id: &str) -> bool {
    let off = property(id, &NO_EFFECTS).and_then(|value| u32::try_from(&value).ok());
    off.unwrap_or(0) == 0
}

pub fn set_effects(id: &str, on: bool) -> Result<()> {
    set_property(id, &NO_EFFECTS, &PROPVARIANT::from(u32::from(!on)))
}

pub fn is_exclusive_allowed(id: &str) -> bool {
    let on = property(id, &EXCLUSIVE).and_then(|value| bool::try_from(&value).ok());
    on.unwrap_or(true)
}

pub fn allow_exclusive(id: &str, on: bool) -> Result<()> {
    set_property(id, &EXCLUSIVE, &PROPVARIANT::from(on))
}

/// Bits and samples per second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub channels: u16,
    pub bits: u16,
    pub rate: u32,
}

const PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);

fn raw_format(id: &str) -> Result<WAVEFORMATEXTENSIBLE> {
    let id = HSTRING::from(id);
    let mut format = std::ptr::null_mut();
    // SAFETY: Windows allocates the structure, which is copied and released. A plain
    // WAVEFORMATEX is shorter, so only as much is read as it says it has.
    unsafe {
        policy()?.get_device_format(PCWSTR(id.as_ptr()), 0, &mut format).ok()?;
        let mut copy = WAVEFORMATEXTENSIBLE::default();
        let size = size_of::<WAVEFORMATEX>() + usize::from((*format).Format.cbSize);
        let size = size.min(size_of::<WAVEFORMATEXTENSIBLE>());
        std::ptr::copy_nonoverlapping(format.cast::<u8>(), (&raw mut copy).cast::<u8>(), size);
        CoTaskMemFree(Some(format.cast()));
        Ok(copy)
    }
}

pub fn format(id: &str) -> Result<Format> {
    let raw = raw_format(id)?;
    // The structure is packed, so its fields are copied.
    let (channels, container, rate) =
        (raw.Format.nChannels, raw.Format.wBitsPerSample, raw.Format.nSamplesPerSec);
    // SAFETY: both views of the union are the same number.
    let valid = unsafe { raw.Samples.wValidBitsPerSample };
    let bits = if raw.Format.cbSize >= 22 && valid > 0 { valid } else { container };
    Ok(Format { channels, bits, rate })
}

fn build(format: Format, mask: u32) -> WAVEFORMATEXTENSIBLE {
    // 24 bits travel in 32.
    let container = if format.bits == 24 { 32 } else { format.bits };
    let block = format.channels * container / 8;
    let mut raw = WAVEFORMATEXTENSIBLE::default();
    raw.Format.wFormatTag = WAVE_FORMAT_EXTENSIBLE as u16;
    raw.Format.nChannels = format.channels;
    raw.Format.nSamplesPerSec = format.rate;
    raw.Format.nAvgBytesPerSec = format.rate * u32::from(block);
    raw.Format.nBlockAlign = block;
    raw.Format.wBitsPerSample = container;
    raw.Format.cbSize = 22;
    raw.Samples.wValidBitsPerSample = format.bits;
    raw.dwChannelMask = mask;
    raw.SubFormat = PCM;
    raw
}

fn channel_mask(id: &str) -> u32 {
    raw_format(id).map_or(3, |raw| raw.dwChannelMask)
}

/// Formats the device takes, among those people use.
pub fn formats(id: &str) -> Vec<Format> {
    let Ok(now) = format(id) else { return Vec::new() };
    let mask = channel_mask(id);
    let client = || -> Result<IAudioClient> {
        // SAFETY: plain COM calls; the string outlives them.
        unsafe {
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            all.GetDevice(&HSTRING::from(id))?.Activate(CLSCTX_ALL, None)
        }
    };
    let Ok(client) = client() else { return vec![now] };
    let mut formats = Vec::new();
    for bits in [16, 24] {
        for rate in [44_100, 48_000, 88_200, 96_000, 176_400, 192_000] {
            let format = Format { channels: now.channels, bits, rate };
            let raw = build(format, mask);
            // SAFETY: the structure outlives the call, which only asks.
            let answer = unsafe {
                client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, (&raw const raw).cast(), None)
            };
            if format == now || answer.is_ok() {
                formats.push(format);
            }
        }
    }
    if !formats.contains(&now) {
        formats.insert(0, now);
    }
    formats
}

pub fn set_format(id: &str, format: Format) -> Result<()> {
    let raw = build(format, channel_mask(id));
    let id = HSTRING::from(id);
    // SAFETY: the structure and the string outlive the call.
    unsafe { policy()?.set_device_format(PCWSTR(id.as_ptr()), &raw, &raw).ok() }
}

/// The level of each channel, 0 to 1.
pub fn channels(id: &str) -> Result<Vec<f32>> {
    let volume = volume_of(id)?;
    // SAFETY: the interface is alive.
    unsafe {
        (0..volume.GetChannelCount()?)
            .map(|channel| volume.GetChannelVolumeLevelScalar(channel))
            .collect()
    }
}

pub fn set_channel(id: &str, channel: u32, level: f32) -> Result<()> {
    // SAFETY: the interface is alive; a null context is allowed.
    unsafe {
        let level = level.clamp(0.0, 1.0);
        volume_of(id)?.SetChannelVolumeLevelScalar(channel, level, std::ptr::null())
    }
}

/// The loudest moment within `time`, 0 to 1. Blocks that long.
pub fn listen(id: &str, time: std::time::Duration) -> Result<f32> {
    // SAFETY: plain COM calls. The microphone is only measured: what it records stays in the
    // buffer and is dropped with the client.
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = all.GetDevice(&HSTRING::from(id))?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let format = client.GetMixFormat()?;
        let ready = client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 10_000_000, 0, format, None);
        CoTaskMemFree(Some(format.cast_const().cast()));
        ready?;
        client.Start()?;
        let meter: IAudioMeterInformation = device.Activate(CLSCTX_ALL, None)?;
        let started = std::time::Instant::now();
        let mut loudest = 0f32;
        while started.elapsed() < time {
            loudest = loudest.max(meter.GetPeakValue()?);
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        client.Stop()?;
        Ok(loudest)
    }
}

/// A program that plays something, or has lately.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub process: u32,
    /// Sounds of Windows itself.
    pub system: bool,
    pub volume: Volume,
}

fn with_sessions(mut body: impl FnMut(&IAudioSessionControl2, bool) -> Result<()>) -> Result<()> {
    // SAFETY: plain COM calls with valid arguments.
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = all.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
        let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
        let sessions = manager.GetSessionEnumerator()?;
        for index in 0..sessions.GetCount()? {
            let session: IAudioSessionControl2 = sessions.GetSession(index)?.cast()?;
            if session.GetState()? != AudioSessionStateExpired {
                body(&session, session.IsSystemSoundsSession() == S_OK)?;
            }
        }
    }
    Ok(())
}

/// One for each program, the sounds of Windows first.
pub fn sessions() -> Result<Vec<Session>> {
    let mut found: Vec<Session> = Vec::new();
    with_sessions(|session, system| {
        // SAFETY: the interfaces are alive.
        unsafe {
            let process = if system { 0 } else { session.GetProcessId()? };
            let volume: ISimpleAudioVolume = session.cast()?;
            if !found.iter().any(|known| known.process == process) {
                let volume =
                    Volume { level: volume.GetMasterVolume()?, muted: volume.GetMute()?.as_bool() };
                found.push(Session { process, system, volume });
            }
        }
        Ok(())
    })?;
    found.sort_by_key(|session| !session.system);
    Ok(found)
}

/// Changes all sessions of a program. 0 stands for the sounds of Windows.
pub fn set_session(process: u32, level: Option<f32>, muted: Option<bool>) -> Result<()> {
    with_sessions(|session, system| {
        // SAFETY: the interfaces are alive; a null context is allowed.
        unsafe {
            if (if system { 0 } else { session.GetProcessId()? }) != process {
                return Ok(());
            }
            let volume: ISimpleAudioVolume = session.cast()?;
            if let Some(level) = level {
                volume.SetMasterVolume(level.clamp(0.0, 1.0), std::ptr::null())?;
            }
            if let Some(muted) = muted {
                volume.SetMute(muted, std::ptr::null())?;
            }
        }
        Ok(())
    })
}

/// # Safety
/// COM has to be initialized on this thread.
unsafe fn list_devices(
    all: &IMMDeviceEnumerator,
    flow: EDataFlow,
    states: DEVICE_STATE,
) -> Result<Vec<Device>> {
    // SAFETY: plain COM calls with valid arguments.
    unsafe {
        let current = all
            .GetDefaultAudioEndpoint(flow, eMultimedia)
            .and_then(|device| id_of(&device))
            .unwrap_or_default();
        let list = all.EnumAudioEndpoints(flow, states)?;
        (0..list.GetCount()?)
            .map(|index| {
                let device = list.Item(index)?;
                let id = id_of(&device)?;
                let active = device.GetState()? == DEVICE_STATE_ACTIVE;
                Ok(Device { name: name_of(&device)?, current: id == current, id, active })
            })
            .collect()
    }
}

fn take_string(text: PWSTR) -> String {
    // SAFETY: Windows gives us a valid string that is ours to free.
    unsafe {
        let copy = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0 as *const c_void));
        copy
    }
}

fn id_of(device: &IMMDevice) -> Result<String> {
    // SAFETY: the interface is alive.
    unsafe { device.GetId() }.map(take_string)
}

fn name_of(device: &IMMDevice) -> Result<String> {
    // SAFETY: the interface is alive and the key is a constant.
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ)?;
        PropVariantToStringAlloc(&store.GetValue(&DEVICE_NAME)?).map(take_string)
    }
}

const POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

/// Methods without arguments are not used. They hold their place in the table.
#[windows::core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    fn get_mix_format(&self) -> HRESULT;
    fn get_device_format(
        &self,
        device: PCWSTR,
        default: i32,
        format: *mut *mut WAVEFORMATEXTENSIBLE,
    ) -> HRESULT;
    fn reset_device_format(&self, device: PCWSTR) -> HRESULT;
    fn set_device_format(
        &self,
        device: PCWSTR,
        format: *const WAVEFORMATEXTENSIBLE,
        mix: *const WAVEFORMATEXTENSIBLE,
    ) -> HRESULT;
    fn get_processing_period(&self) -> HRESULT;
    fn set_processing_period(&self) -> HRESULT;
    fn get_share_mode(&self) -> HRESULT;
    fn set_share_mode(&self) -> HRESULT;
    fn get_property_value(&self) -> HRESULT;
    fn set_property_value(
        &self,
        device: PCWSTR,
        effects: i32,
        key: *const PROPERTYKEY,
        value: *const PROPVARIANT,
    ) -> HRESULT;
    fn set_default_endpoint(&self, device: PCWSTR, role: ERole) -> HRESULT;
    fn set_endpoint_visibility(&self, device: PCWSTR, visible: i32) -> HRESULT;
}

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeNotices(Target);

impl IAudioEndpointVolumeCallback_Impl for VolumeNotices_Impl {
    fn OnNotify(&self, _: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        self.0.post(self.0.volume_changed);
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct DeviceNotices(Target);

impl IMMNotificationClient_Impl for DeviceNotices_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        self.0.post(self.0.device_changed);
        Ok(())
    }

    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }

    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> Result<()> {
        if flow == eRender && role == eMultimedia {
            self.0.post(self.0.device_changed);
        }
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbols_follow_the_level() {
        let glyph = |level, muted| Volume { level, muted }.glyph();
        assert_eq!(glyph(0.8, true), '\u{E74F}');
        assert_eq!(glyph(0.0, false), '\u{E992}');
        assert_ne!(glyph(0.2, false), glyph(0.5, false));
        assert_ne!(glyph(0.5, false), glyph(0.9, false));
    }

    /// Reads only: the volume stays as it is.
    #[test]
    fn the_default_device_is_in_the_list() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        let audio = Audio::start(HWND::default(), 0, 0).unwrap();
        let list = audio.list();
        if let Some(volume) = audio.volume() {
            assert!((0.0..=1.0).contains(&volume.level));
            assert_eq!(list.iter().filter(|device| device.current).count(), 1);
            assert!(list.iter().all(|device| !device.name.is_empty()));
        }
    }
}
