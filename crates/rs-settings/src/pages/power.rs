use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Foundation::{HLOCAL, LocalFree},
        System::Power::{
            ACCESS_SCHEME, GetSystemPowerStatus, PowerEnumerate, PowerGetActiveScheme,
            PowerReadACValueIndex, PowerReadDCValueIndex, PowerReadFriendlyName,
            PowerSetActiveScheme, PowerWriteACValueIndex, PowerWriteDCValueIndex,
            SYSTEM_POWER_STATUS,
        },
        System::Registry::HKEY_LOCAL_MACHINE,
    },
    core::GUID,
};

use super::Flag;
use crate::{
    admin::{self, Task},
    model::{After, Row, percent},
    sys,
};

const VIDEO: GUID = GUID::from_u128(0x7516b95f_f776_4464_8c53_06167f40cc99);
const SCREEN_OFF: GUID = GUID::from_u128(0x3c0bc021_c8a8_4e07_a973_6b14cbcb2b7e);
const SLEEP: GUID = GUID::from_u128(0x238c9fa8_0aad_41ed_83f4_97be242c8f20);
const HIBERNATE: GUID = GUID::from_u128(0x9d7815a6_7ee4_497e_8888_515a05f02364);
const BUTTONS: GUID = GUID::from_u128(0x4f971e89_eebd_4455_a8de_9e59040e7347);
const POWER_BUTTON: GUID = GUID::from_u128(0x7648efa3_dd9c_4e3e_b566_50f929386280);
const SLEEP_BUTTON: GUID = GUID::from_u128(0x96996bc0_ad50_47ec_923b_6f41874dd9eb);
const LID: GUID = GUID::from_u128(0x5ca83367_6e45_459f_a27b_476b1d01c936);
const SAVER: GUID = GUID::from_u128(0xde830923_a562_41af_a086_e3a2c6bad2da);
const SAVER_LEVEL: GUID = GUID::from_u128(0xe69653ca_cf7f_4f05_aa73_cb833fa90ad4);
const STANDBY: GUID = GUID::from_u128(0x29f6c1db_86da_48c5_9fdb_f2b67b1f44da);
/// 0 is never.
const MINUTES: [u32; 13] = [1, 2, 3, 5, 10, 15, 20, 30, 45, 60, 120, 240, 0];

fn active() -> Option<GUID> {
    let mut plan = std::ptr::null_mut();
    // SAFETY: Windows allocates the id, which is copied and released.
    unsafe {
        PowerGetActiveScheme(None, &mut plan).ok().ok()?;
        let copy = *plan;
        LocalFree(Some(HLOCAL(plan.cast())));
        Some(copy)
    }
}

fn plans() -> Vec<(GUID, String)> {
    let mut plans = Vec::new();
    for index in 0..50 {
        let (mut plan, mut size) = (GUID::zeroed(), size_of::<GUID>() as u32);
        let mut name = [0u16; 128];
        let mut length = size_of_val(&name) as u32;
        // SAFETY: both buffers come with their sizes in bytes.
        unsafe {
            let out = Some((&raw mut plan).cast());
            if PowerEnumerate(None, None, None, ACCESS_SCHEME, index, out, &mut size).is_err() {
                break;
            }
            let out = Some(name.as_mut_ptr().cast());
            let _ = PowerReadFriendlyName(None, Some(&plan), None, None, out, &mut length);
        }
        let end = name.iter().position(|unit| *unit == 0).unwrap_or(0);
        plans.push((plan, String::from_utf16_lossy(&name[..end])));
    }
    plans
}

fn say(minutes: u32) -> String {
    match minutes {
        0 => "Never".into(),
        1 => "1 minute".into(),
        60 => "1 hour".into(),
        61.. if minutes.is_multiple_of(60) => format!("{} hours", minutes / 60),
        _ => format!("{minutes} minutes"),
    }
}

/// In the units of the setting, such as seconds.
fn read(plan: GUID, group: GUID, setting: GUID, battery: bool) -> u32 {
    let mut seconds = 0;
    // SAFETY: the ids and the out-pointer outlive the calls.
    unsafe {
        if battery {
            PowerReadDCValueIndex(None, Some(&plan), Some(&group), Some(&setting), &mut seconds);
        } else {
            let _ = PowerReadACValueIndex(
                None,
                Some(&plan),
                Some(&group),
                Some(&setting),
                &mut seconds,
            );
        }
    }
    seconds
}

fn write(plan: GUID, group: GUID, setting: GUID, battery: bool, value: u32) -> Result<()> {
    // SAFETY: the ids outlive the calls.
    unsafe {
        let (group, setting) = (Some(&raw const group), Some(&raw const setting));
        if battery {
            PowerWriteDCValueIndex(None, &plan, group, setting, value);
        } else {
            PowerWriteACValueIndex(None, &plan, group, setting, value).ok()?;
        }
        // Only now it takes effect.
        PowerSetActiveScheme(None, Some(&plan)).ok()?;
    }
    Ok(())
}

fn time_row(title: &str, glyph: char, place: (GUID, GUID, GUID), battery: bool) -> Row {
    let (plan, group, setting) = place;
    let now = read(plan, group, setting, battery) / 60;
    let mut times = MINUTES.to_vec();
    if !times.contains(&now) {
        times.push(now);
        // Never comes last.
        times.sort_unstable_by_key(|time| time.wrapping_sub(1));
    }
    let at = times.iter().position(|time| *time == now);
    let options = times.iter().map(|time| say(*time)).collect();
    Row::new(glyph, title)
        .choice(options, at, move |index| write(plan, group, setting, battery, times[index] * 60))
}

pub fn rows() -> Vec<Row> {
    let mut rows = Vec::new();
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: a valid out-pointer.
    let known = unsafe { GetSystemPowerStatus(&mut status) }.is_ok();
    let battery = known && status.BatteryFlag & 0x80 == 0 && status.BatteryLifePercent <= 100;
    if battery {
        let level = f32::from(status.BatteryLifePercent) / 100.0;
        let state = if status.ACLineStatus == 1 { "Plugged in" } else { "On battery" };
        rows.push(
            Row::new('\u{E83F}', "Battery")
                .group("Battery")
                .about(format!("{}, {state}", percent(level)))
                .meter(level),
        );
    }
    let plans = plans();
    let active = active();
    if !plans.is_empty() {
        let at = plans.iter().position(|(plan, _)| Some(*plan) == active);
        let options = plans.iter().map(|(_, name)| name.clone()).collect();
        rows.push(
            Row::new('\u{E945}', "Power plan")
                .group("Energy")
                .about("Between speed and saving")
                .choice(options, at, move |index| {
                    // SAFETY: the id outlives the call.
                    unsafe { PowerSetActiveScheme(None, Some(&plans[index].0)).ok()? };
                    Ok(())
                }),
        );
    }
    // Only the balanced plan has them. The others are what they are called.
    if active == Some(BALANCED) {
        let now = mode();
        let at = MODES.iter().position(|(mode, _)| *mode == now);
        let options = MODES.iter().map(|(_, name)| (*name).to_owned()).collect();
        rows.push(Row::new('\u{E945}', "Power mode").choice(options, at, |index| {
            // SAFETY: the id is passed by value.
            if unsafe { PowerSetActiveOverlayScheme(MODES[index].0) } != 0 {
                bail!("Windows did not take this mode");
            }
            Ok(())
        }));
    }
    if let Some(plan) = active {
        let hibernates = hive_number("HibernateEnabled") == Some(1);
        for on_battery in [false, true] {
            if on_battery && !battery {
                continue;
            }
            let title = if on_battery { "On battery" } else { "When nobody is there" };
            rows.push(
                time_row(
                    "Turn the screen off after",
                    '\u{E7F4}',
                    (plan, VIDEO, SCREEN_OFF),
                    on_battery,
                )
                .group(title),
            );
            rows.push(time_row("Sleep after", '\u{E708}', (plan, SLEEP, STANDBY), on_battery));
            if hibernates {
                rows.push(time_row(
                    "Hibernate after",
                    '\u{E708}',
                    (plan, SLEEP, HIBERNATE),
                    on_battery,
                ));
            }
        }
        let mut first = true;
        for (title, glyph, setting) in [
            ("The power button", '\u{E7E8}', POWER_BUTTON),
            ("The sleep button", '\u{E708}', SLEEP_BUTTON),
            ("Closing the lid", '\u{E7F8}', LID),
        ] {
            if setting == LID && !battery {
                continue;
            }
            let options = super::names(&["Nothing", "Sleep", "Hibernate", "Shut down"]);
            let now = read(plan, BUTTONS, setting, false) as usize;
            let row = Row::new(glyph, title).choice(
                options,
                Some(now).filter(|now| *now < 4),
                move |index| {
                    if battery {
                        write(plan, BUTTONS, setting, true, index as u32)?;
                    }
                    write(plan, BUTTONS, setting, false, index as u32)
                },
            );
            rows.push(if std::mem::take(&mut first) { row.group("Buttons") } else { row });
        }
        if battery {
            let options = [0, 10, 20, 30, 50, 100];
            let now = read(plan, SAVER, SAVER_LEVEL, true);
            let names = options.iter().map(|level| match level {
                0 => "Never".to_owned(),
                100 => "Always".to_owned(),
                level => format!("Below {level}%"),
            });
            rows.push(
                Row::new('\u{EC0A}', "Energy saver")
                    .group("Saving")
                    .about("Less in the background, and a darker screen")
                    .choice(
                        names.collect(),
                        options.iter().position(|level| *level == now),
                        move |index| write(plan, SAVER, SAVER_LEVEL, true, options[index]),
                    ),
            );
        }
        rows.push(
            Row::new('\u{EC0A}', "Save energy")
                .group("Recommendations")
                .about("Screen off after 3 minutes, sleep after 10")
                .button("Apply", move || {
                    write(plan, VIDEO, SCREEN_OFF, false, 3 * 60)?;
                    write(plan, SLEEP, STANDBY, false, 10 * 60)?;
                    Ok(After::Reload)
                }),
        );
        rows.push(
            Row::new('\u{E708}', "Hibernate")
                .group("System")
                .about("Off without losing anything. Needs space on the drive of Windows")
                .admin()
                .switch(hibernates, |on| {
                    admin::ask(&[Task::run(&["powercfg.exe", "/h", if on { "on" } else { "off" }])])
                }),
        );
        if hibernates {
            rows.push(
                Flag::machine(SESSION, "HiberbootEnabled").on_by_default().row(
                    Row::new('\u{E945}', "Fast startup")
                        .about("Shutting down keeps the core of Windows"),
                ),
            );
        }
    }
    rows.push(
        Row::new('\u{E9D9}', "Battery report")
            .group("More")
            .about("Also what keeps the computer awake")
            .button("Create", || {
                let file = std::env::temp_dir().join("rs-battery-report.html");
                let path = file.display().to_string();
                sys::run("powercfg.exe", &["/batteryreport", "/output", &path])
                    .context("Only a computer with a battery has this report")?;
                rs_ui::shell::launch(&path)?;
                Ok(After::Stay)
            }),
    );
    rows.push(
        Row::new('\u{E7E8}', "All power options")
            .about("The control panel of Windows")
            .open("powercfg.cpl", ""),
    );
    rows
}

const SESSION: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Power";
const BALANCED: GUID = GUID::from_u128(0x381b4222_f694_41f0_9685_ff5bb260df2e);
const MODES: [(GUID, &str); 3] = [
    (GUID::from_u128(0x961cc777_2547_4f9d_8174_7d86181b8a7a), "Best efficiency"),
    (GUID::from_u128(0), "Balanced"),
    (GUID::from_u128(0xded574b5_45a0_4f42_8737_46345c09c238), "Best performance"),
];

#[link(name = "powrprof", kind = "raw-dylib")]
unsafe extern "system" {
    /// Not in the documentation, but what the slider in Windows 10 and 11 calls.
    fn PowerSetActiveOverlayScheme(mode: GUID) -> u32;
    fn PowerGetEffectiveOverlayScheme(mode: *mut GUID) -> u32;
}

fn mode() -> GUID {
    let mut mode = GUID::zeroed();
    // SAFETY: a valid out-pointer.
    unsafe { PowerGetEffectiveOverlayScheme(&mut mode) };
    mode
}

fn hive_number(name: &str) -> Option<u32> {
    sys::number(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Power", name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_in_words() {
        let said: Vec<String> = [0, 1, 45, 60, 90, 120].into_iter().map(say).collect();
        assert_eq!(said, ["Never", "1 minute", "45 minutes", "1 hour", "90 minutes", "2 hours"]);
    }
}
