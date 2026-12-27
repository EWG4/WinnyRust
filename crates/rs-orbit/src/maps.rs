//! Loads the large maps of what is looked at, and only those.

use std::sync::Arc;

use crate::{
    bodies::{BODIES, EARTH},
    scene::{Maps, Target},
    station::Station,
    texture::{Chart, Relief, Veil},
};

/// How closely something is looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Detail {
    /// It fits into the picture.
    Whole,
    /// Only a part of it does.
    Near,
}

/// Needs COM.
/// With `online`, the Earth has the clouds of these days.
pub fn load(target: Target, detail: Detail, online: bool) -> Maps {
    match try_load(target, detail, online) {
        Ok(maps) => maps,
        Err(error) => {
            tracing::warn!(%error, "a map cannot be read");
            Maps::default()
        }
    }
}

/// Those that come with the program.
pub fn usual_clouds() -> windows::core::Result<Veil> {
    Veil::read(include_bytes!("../assets/clouds.map"))
}

fn try_load(target: Target, detail: Detail, online: bool) -> windows::core::Result<Maps> {
    let index = match target {
        Target::System => return Ok(Maps::default()),
        Target::Body(index) => index,
        Target::Station | Target::Horizon => EARTH,
    };
    let map = &BODIES[index].map;
    // The largest size of the Earth is only needed from nearby.
    let whole = index == EARTH && detail == Detail::Whole;
    let chart = Chart::read(map.large)?;
    let chart = if whole { chart.smaller() } else { chart };
    let relief = map
        .relief
        .map(|(bytes, most)| Relief::decode(bytes, most))
        .transpose()?
        .map(|relief| if whole { relief.smaller() } else { relief });
    let (mut clouds, mut night) = (None, None);
    if index == EARTH {
        let known = online.then(crate::clouds::known).flatten();
        clouds = Some(Arc::new(match known {
            Some(clouds) => clouds,
            None => usual_clouds()?,
        }));
        night = Some(Arc::new(Veil::decode(include_bytes!("../assets/night.jpg"))?));
    }
    let station = match target {
        Target::Station => Some(Arc::new(Station::load()?)),
        _ => None,
    };
    Ok(Maps {
        station,
        owner: Some(index),
        chart: Some(Arc::new(chart)),
        relief: relief.map(Arc::new),
        clouds,
        night,
    })
}
