//! A large city for every time zone of Windows. The country that Windows is set to is often not
//! where the computer is, but people do set their clock.

/// The name of the zone in the registry without " Standard Time", the city, latitude and longitude.
#[rustfmt::skip]
pub const ZONES: [(&str, &str, f64, f64); 142] = [
    ("Dateline", "", 0.0, -179.0), ("UTC-11", "", 0.0, -165.0),
    ("Aleutian", "Adak", 51.9, -176.7), ("Hawaiian", "Honolulu", 21.3, -157.9),
    ("Marquesas", "Nuku Hiva", -8.9, -140.1), ("Alaskan", "Anchorage", 61.2, -149.9),
    ("UTC-09", "", 0.0, -135.0), ("Pacific Standard Time (Mexico)", "Tijuana", 32.5, -117.0),
    ("UTC-08", "", 0.0, -120.0), ("Pacific", "Los Angeles", 34.1, -118.2),
    ("US Mountain", "Phoenix", 33.4, -112.1), ("Mountain Standard Time (Mexico)", "Mazatlán", 23.2, -106.4),
    ("Mountain", "Denver", 39.7, -105.0), ("Yukon", "Whitehorse", 60.7, -135.1),
    ("Central America", "Guatemala City", 14.6, -90.5), ("Central", "Chicago", 41.9, -87.6),
    ("Easter Island", "Hanga Roa", -27.1, -109.4), ("Central Standard Time (Mexico)", "Mexico City", 19.4, -99.1),
    ("Canada Central", "Regina", 50.4, -104.6), ("SA Pacific", "Bogotá", 4.7, -74.1),
    ("Eastern Standard Time (Mexico)", "Cancún", 21.2, -86.8), ("Eastern", "New York", 40.7, -74.0),
    ("Haiti", "Port-au-Prince", 18.5, -72.3), ("Cuba", "Havana", 23.1, -82.4),
    ("US Eastern", "Indianapolis", 39.8, -86.2), ("Turks And Caicos", "Cockburn Town", 21.5, -71.1),
    ("Atlantic", "Halifax", 44.6, -63.6), ("Venezuela", "Caracas", 10.5, -66.9),
    ("Central Brazilian", "Cuiabá", -15.6, -56.1), ("SA Western", "La Paz", -16.5, -68.1),
    ("Pacific SA", "Santiago", -33.4, -70.7), ("Newfoundland", "St. John's", 47.6, -52.7),
    ("Tocantins", "Araguaína", -7.2, -48.2), ("Paraguay", "Asunción", -25.3, -57.6),
    ("E. South America", "São Paulo", -23.6, -46.6), ("SA Eastern", "Cayenne", 4.9, -52.3),
    ("Argentina", "Buenos Aires", -34.6, -58.4), ("Greenland", "Nuuk", 64.2, -51.7),
    ("Montevideo", "Montevideo", -34.9, -56.2), ("Magallanes", "Punta Arenas", -53.2, -70.9),
    ("Saint Pierre", "Saint-Pierre", 46.8, -56.2), ("Bahia", "Salvador", -13.0, -38.5),
    ("UTC-02", "", 0.0, -30.0), ("Azores", "Ponta Delgada", 37.7, -25.7),
    ("Cape Verde", "Praia", 14.9, -23.5), ("UTC", "Greenwich", 51.5, 0.0),
    ("GMT", "London", 51.5, -0.1), ("Greenwich", "Accra", 5.6, -0.2),
    ("Sao Tome", "São Tomé", 0.3, 6.7), ("Morocco", "Casablanca", 33.6, -7.6),
    ("W. Europe", "Berlin", 52.5, 13.4), ("Central Europe", "Budapest", 47.5, 19.0),
    ("Romance", "Paris", 48.9, 2.4), ("Central European", "Warsaw", 52.2, 21.0),
    ("W. Central Africa", "Lagos", 6.5, 3.4), ("GTB", "Athens", 38.0, 23.7),
    ("Middle East", "Beirut", 33.9, 35.5), ("Egypt", "Cairo", 30.0, 31.2),
    ("E. Europe", "Chișinău", 47.0, 28.9), ("West Bank", "Hebron", 31.5, 35.1),
    ("South Africa", "Johannesburg", -26.2, 28.0), ("FLE", "Kyiv", 50.5, 30.5),
    ("Israel", "Jerusalem", 31.8, 35.2), ("South Sudan", "Juba", 4.9, 31.6),
    ("Kaliningrad", "Kaliningrad", 54.7, 20.5), ("Sudan", "Khartoum", 15.5, 32.6),
    ("Libya", "Tripoli", 32.9, 13.2), ("Namibia", "Windhoek", -22.6, 17.1),
    ("Jordan", "Amman", 31.9, 35.9), ("Arabic", "Baghdad", 33.3, 44.4),
    ("Syria", "Damascus", 33.5, 36.3), ("Turkey", "Istanbul", 41.0, 29.0),
    ("Arab", "Riyadh", 24.7, 46.7), ("Belarus", "Minsk", 53.9, 27.6),
    ("Russian", "Moscow", 55.8, 37.6), ("E. Africa", "Nairobi", -1.3, 36.8),
    ("Volgograd", "Volgograd", 48.7, 44.5), ("Iran", "Tehran", 35.7, 51.4),
    ("Arabian", "Dubai", 25.2, 55.3), ("Astrakhan", "Astrakhan", 46.3, 48.0),
    ("Azerbaijan", "Baku", 40.4, 49.9), ("Russia Time Zone 3", "Samara", 53.2, 50.1),
    ("Mauritius", "Port Louis", -20.2, 57.5), ("Saratov", "Saratov", 51.5, 46.0),
    ("Georgian", "Tbilisi", 41.7, 44.8), ("Caucasus", "Yerevan", 40.2, 44.5),
    ("Afghanistan", "Kabul", 34.5, 69.2), ("West Asia", "Tashkent", 41.3, 69.2),
    ("Qyzylorda", "Kyzylorda", 44.8, 65.5), ("Ekaterinburg", "Yekaterinburg", 56.8, 60.6),
    ("Pakistan", "Karachi", 24.9, 67.0), ("India", "New Delhi", 28.6, 77.2),
    ("Sri Lanka", "Colombo", 6.9, 79.9), ("Nepal", "Kathmandu", 27.7, 85.3),
    ("Central Asia", "Bishkek", 42.9, 74.6), ("Bangladesh", "Dhaka", 23.8, 90.4),
    ("Omsk", "Omsk", 55.0, 73.4), ("Myanmar", "Yangon", 16.8, 96.2),
    ("SE Asia", "Bangkok", 13.8, 100.5), ("Altai", "Barnaul", 53.3, 83.8),
    ("W. Mongolia", "Khovd", 48.0, 91.6), ("North Asia", "Krasnoyarsk", 56.0, 92.9),
    ("N. Central Asia", "Novosibirsk", 55.0, 82.9), ("Tomsk", "Tomsk", 56.5, 85.0),
    ("China", "Beijing", 39.9, 116.4), ("North Asia East", "Irkutsk", 52.3, 104.3),
    ("Singapore", "Singapore", 1.4, 103.8), ("W. Australia", "Perth", -32.0, 115.9),
    ("Taipei", "Taipei", 25.0, 121.6), ("Ulaanbaatar", "Ulaanbaatar", 47.9, 106.9),
    ("Aus Central W.", "Eucla", -31.7, 128.9), ("Transbaikal", "Chita", 52.0, 113.5),
    ("Tokyo", "Tokyo", 35.7, 139.7), ("North Korea", "Pyongyang", 39.0, 125.8),
    ("Korea", "Seoul", 37.6, 127.0), ("Yakutsk", "Yakutsk", 62.0, 129.7),
    ("Cen. Australia", "Adelaide", -34.9, 138.6), ("AUS Central", "Darwin", -12.5, 130.8),
    ("E. Australia", "Brisbane", -27.5, 153.0), ("AUS Eastern", "Sydney", -33.9, 151.2),
    ("West Pacific", "Port Moresby", -9.4, 147.2), ("Tasmania", "Hobart", -42.9, 147.3),
    ("Vladivostok", "Vladivostok", 43.1, 131.9), ("Lord Howe", "Lord Howe Island", -31.6, 159.1),
    ("Bougainville", "Arawa", -6.2, 155.6), ("Russia Time Zone 10", "Srednekolymsk", 67.5, 153.7),
    ("Magadan", "Magadan", 59.6, 150.8), ("Norfolk", "Kingston", -29.1, 168.0),
    ("Sakhalin", "Yuzhno-Sakhalinsk", 47.0, 142.7), ("Central Pacific", "Honiara", -9.4, 160.0),
    ("Russia Time Zone 11", "Petropavlovsk-Kamchatsky", 53.0, 158.7), ("New Zealand", "Auckland", -36.8, 174.8),
    ("Fiji", "Suva", -18.1, 178.4), ("Chatham Islands", "Waitangi", -43.9, -176.5),
    ("Samoa", "Apia", -13.8, -171.8), ("Alberta", "Edmonton", 53.5, -113.5),
    ("British Columbia", "Vancouver", 49.3, -123.1), ("Manitoba", "Winnipeg", 49.9, -97.1),
    ("Kamchatka", "Petropavlovsk", 53.0, 158.7), ("Line Islands", "Kiritimati", 1.9, -157.4),
    ("Mid-Atlantic", "", 0.0, -30.0), ("Tonga", "Nukuʻalofa", -21.1, -175.2),
];

pub fn find(zone: &str) -> Option<(&'static str, f64, f64)> {
    let short = zone.strip_suffix(" Standard Time").unwrap_or(zone);
    let found = ZONES.iter().find(|(name, city, ..)| *name == short && !city.is_empty());
    found.map(|(_, city, latitude, longitude)| (*city, *latitude, *longitude))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zones() {
        assert_eq!(find("Arabic Standard Time").unwrap().0, "Baghdad");
        assert_eq!(find("Central Standard Time (Mexico)").unwrap().0, "Mexico City");
        assert_eq!(find("Central Standard Time").unwrap().0, "Chicago");
        assert_eq!(find("UTC-11"), None);
        assert_eq!(find("Nowhere"), None);
    }

    /// Every zone of this Windows has an entry, and the clock there fits to the longitude.
    #[test]
    fn windows_has_no_others() {
        use windows::Win32::System::Time::{
            DYNAMIC_TIME_ZONE_INFORMATION, EnumDynamicTimeZoneInformation,
        };
        let mut missing = Vec::new();
        for index in 0.. {
            let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
            // SAFETY: a valid out-pointer.
            if unsafe { EnumDynamicTimeZoneInformation(index, &mut zone) } != 0 {
                break;
            }
            let name = String::from_utf16_lossy(&zone.TimeZoneKeyName);
            let name = name.trim_end_matches('\0');
            let short = name.strip_suffix(" Standard Time").unwrap_or(name);
            match ZONES.iter().find(|(known, ..)| *known == short) {
                None if short.starts_with("UTC") => {}
                None => missing.push(name.to_owned()),
                Some((.., longitude)) => {
                    let hours = -f64::from(zone.Bias) / 60.0;
                    let away = (hours - longitude / 15.0 + 12.0).rem_euclid(24.0) - 12.0;
                    assert!(away.abs() < 3.6, "{name}: {away}");
                }
            }
        }
        assert!(missing.is_empty(), "{missing:?}");
    }
}
