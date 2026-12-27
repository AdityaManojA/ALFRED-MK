//! Which of several places with one name is meant.
use serde_json::Value;

/// "Paris, Texas" -> ("Paris", "Texas"): the geocoder only knows the first part.
pub fn split_city(city: &str) -> (&str, &str) {
    let (name, rest) = city.split_once(',').unwrap_or((city, ""));
    (name.trim(), rest.trim())
}

/// What to look up, and the time zone for best_place. The user's own city, named or not, is the saved
/// one and most likely near this computer; any other city they name is the best known of that name.
pub fn whose(named: &str, saved: &str) -> (String, String) {
    if named.is_empty() || named.to_lowercase() == split_city(saved).0.to_lowercase() {
        return (saved.to_owned(), local_zone());
    }
    (named.to_owned(), String::new())
}

/// Of the hits of Open-Meteo's geocoder: the one in the region or country named; when none is named,
/// one in the time zone given; else the best known.
/// shortcut: a region is matched by its full name or its country's code, not a state abbreviation such
/// as "TX"; those get the best-known place, keep a table of them if that turns up
pub fn best_place<'a>(found: &'a Value, region: &str, zone: &str) -> Option<&'a Value> {
    let hits = found["results"].as_array()?;
    let is = |h: &Value, key: &str, want: &str| h[key].as_str().is_some_and(|v| v.to_lowercase() == want);
    let (region, zone) = (region.to_lowercase(), zone.to_lowercase());
    let meant = |h: &&Value| match region.is_empty() {
        true => !zone.is_empty() && is(h, "timezone", &zone),
        false => ["admin1", "country", "country_code"].iter().any(|k| is(h, k, &region)),
    };
    hits.iter().find(meant).or_else(|| hits.first())
}

/// This computer's zone, "Europe/Madrid"; "" where /etc/localtime does not tell (Windows).
pub fn local_zone() -> String {
    let link = std::fs::read_link("/etc/localtime").unwrap_or_default();
    link.to_string_lossy().split_once("zoneinfo/").map_or(String::new(), |(_, zone)| zone.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn region_then_time_zone_then_the_best_known() {
        let found = json!({"results": [
            {"id": 1, "country": "Venezuela", "country_code": "VE", "admin1": "Carabobo", "timezone": "America/Caracas"},
            {"id": 2, "country": "Spain", "country_code": "ES", "admin1": "Valencia", "timezone": "Europe/Madrid"}]});
        for (region, zone, id) in [
            ("", "Europe/Madrid", 2),
            ("", "Asia/Tokyo", 1),
            ("", "", 1),
            ("spain", "America/Caracas", 2),
            ("ES", "", 2),
            ("Carabobo", "Europe/Madrid", 1),
            ("Narnia", "Europe/Madrid", 1),
        ] {
            assert_eq!(best_place(&found, region, zone).unwrap()["id"], id, "{region} {zone}");
        }
        assert!(
            best_place(&json!({}), "", "").is_none() && best_place(&json!({"results": []}), "", "").is_none()
        );
        assert_eq!(split_city(" Paris , Texas "), ("Paris", "Texas"));
        assert_eq!(split_city("Paris"), ("Paris", ""));
    }

    #[test]
    fn only_the_users_own_city_is_looked_for_near_this_computer() {
        let own = |city: &str| (city.to_owned(), local_zone());
        assert_eq!(whose("", "Valencia, Spain"), own("Valencia, Spain"));
        assert_eq!(whose("valencia", "Valencia, Spain"), own("Valencia, Spain"));
        assert_eq!(whose("London", "Toronto"), ("London".into(), String::new()));
        assert_eq!(whose("Valencia, Venezuela", "Valencia, Spain").1, "");
        assert_eq!(whose("London", ""), ("London".into(), String::new()));
    }
}
