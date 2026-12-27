//! Which of several places with one name is meant.
use serde_json::Value;

/// "Paris, Texas" -> ("Paris", "Texas"): the geocoder only knows the first part.
pub fn split_city(city: &str) -> (&str, &str) {
    let (name, rest) = city.split_once(',').unwrap_or((city, ""));
    (name.trim(), rest.trim())
}

/// Where the user is, as far as it is known.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Near {
    /// Their own city is asked for, not another one.
    pub own: bool,
    /// What follows the comma in the saved city: a country or a region.
    pub region: String,
    pub zone: String,
}

/// What to look up, and what best_place needs to choose. The user's own city, named or not, is the saved
/// one.
pub fn whose(named: &str, saved: &str) -> (String, Near) {
    let (home, region) = split_city(saved);
    let own = named.is_empty() || named.to_lowercase() == home.to_lowercase();
    let near = Near { own, region: region.to_owned(), zone: local_zone() };
    (if own { saved } else { named }.to_owned(), near)
}

/// A place in the user's country with at least this part of the people of the best known one is the one
/// they mean: Valencia in Spain and not in Venezuela, but Paris in France also for a Texan.
const KNOWN: f64 = 0.1;

/// Of the hits of Open-Meteo's geocoder: the one in the region or country named. When none is named: for
/// the user's own city the one in their time zone; for another one the one in their country or time zone,
/// unless it is a village next to the best known one. Else the best known.
/// shortcut: a region is matched by its full name or its country's code, not a state abbreviation such
/// as "TX"; those get the best-known place, keep a table of them if that turns up
pub fn best_place<'a>(found: &'a Value, region: &str, near: &Near) -> Option<&'a Value> {
    let hits = found["results"].as_array()?;
    let is = |h: &Value, key: &str, want: &str| {
        !want.is_empty() && h[key].as_str().is_some_and(|v| v.to_lowercase() == want.to_lowercase())
    };
    let within =
        |h: &Value, region: &str| ["admin1", "country", "country_code"].iter().any(|k| is(h, k, region));
    let people = |h: &Value| h["population"].as_f64().unwrap_or(0.0);
    let first = hits.first()?;
    let meant = |h: &&Value| match region.is_empty() {
        false => within(h, region),
        true if near.own => is(h, "timezone", &near.zone),
        true => {
            (within(h, &near.region) || is(h, "timezone", &near.zone)) && people(h) >= KNOWN * people(first)
        }
    };
    hits.iter().find(meant).or(Some(first))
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
            {"id": 1, "country": "Venezuela", "country_code": "VE", "admin1": "Carabobo", "population": 1_385_000, "timezone": "America/Caracas"},
            {"id": 2, "country": "Spain", "country_code": "ES", "admin1": "Valencia", "population": 792_000, "timezone": "Europe/Madrid"}]});
        for (region, zone, id) in [
            ("", "Europe/Madrid", 2),
            ("", "Asia/Tokyo", 1),
            ("", "", 1),
            ("spain", "America/Caracas", 2),
            ("ES", "", 2),
            ("Carabobo", "Europe/Madrid", 1),
            ("Narnia", "Europe/Madrid", 1),
        ] {
            for own in [true, false] {
                let near = Near { own, zone: zone.into(), ..Near::default() };
                assert_eq!(best_place(&found, region, &near).unwrap()["id"], id, "{region} {zone} {own}");
            }
        }
        for none in [json!({}), json!({"results": []})] {
            assert!(best_place(&none, "", &Near::default()).is_none());
        }
        assert_eq!(split_city(" Paris , Texas "), ("Paris", "Texas"));
        assert_eq!(split_city("Paris"), ("Paris", ""));
    }

    #[test]
    fn another_city_is_the_one_in_the_users_country_unless_that_is_a_village() {
        let near = |region: &str, zone: &str| Near { own: false, region: region.into(), zone: zone.into() };
        let paris = json!({"results": [
            {"id": 1, "country": "France", "population": 2_138_551, "timezone": "Europe/Paris"},
            {"id": 2, "country": "United States", "population": 24_782, "timezone": "America/Chicago"}]});
        assert_eq!(best_place(&paris, "", &near("", "America/Chicago")).unwrap()["id"], 1);
        assert_eq!(best_place(&paris, "United States", &near("", "")).unwrap()["id"], 2);
        let salem = json!({"results": [
            {"id": 1, "country": "United States", "population": 164_549, "timezone": "America/Los_Angeles"},
            {"id": 2, "country": "India", "population": 778_396, "timezone": "Asia/Kolkata"}]});
        assert_eq!(best_place(&salem, "", &near("India", "")).unwrap()["id"], 2); // by the saved country
        assert_eq!(best_place(&salem, "", &near("", "Asia/Kolkata")).unwrap()["id"], 2); // or this computer's zone
        assert_eq!(best_place(&salem, "", &near("Spain", "Europe/Madrid")).unwrap()["id"], 1);
    }

    #[test]
    fn whose_city_it_is() {
        let ask = |named: &str, saved: &str| {
            let (city, near) = whose(named, saved);
            (city, near.own, near.region)
        };
        let is = |city: &str, own, region: &str| (city.to_owned(), own, region.to_owned());
        assert_eq!(ask("", "Valencia, Spain"), is("Valencia, Spain", true, "Spain"));
        assert_eq!(ask("valencia", "Valencia, Spain"), is("Valencia, Spain", true, "Spain"));
        assert_eq!(ask("London", "Toronto"), is("London", false, ""));
        assert_eq!(ask("Salem", "Pune, India"), is("Salem", false, "India"));
    }
}
