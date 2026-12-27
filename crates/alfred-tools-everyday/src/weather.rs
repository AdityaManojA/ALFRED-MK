//! weather_report, air_quality.
use alfred_core::geo::{Near, best_place, split_city, whose};
use alfred_core::net::Req;
use alfred_core::tool::{Args, Tool, ToolCtx, string};
use alfred_core::{Registry, Res, bail};
use serde_json::{Value, json};

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "weather_report",
            "The real weather now and the forecast for today, tomorrow or the next seven days in a city: temperature, feels \
             like, sky, high and low, chance of rain, wind. Use it for any weather question; never \
             guess the weather.",
            weather_report,
        )
        .param(
            "city",
            string("City with its country: 'Valencia, Spain'. The user's own city when none is named."),
        )
        .param("day", string("today | tomorrow | week: each of the next seven days (default: today)"))
        .required(&["city"]),
    );
    reg.add(
        Tool::new(
            "air_quality",
            "Today's air quality, UV index, chance of rain, sunrise and sunset in a city: 'how is \
             the air', 'when is sunset', 'do I need an umbrella or sunscreen'.",
            air_quality,
        )
        .param(
            "city",
            string("City with its country: 'Valencia, Spain'. The user's own city when none is named."),
        )
        .required(&["city"]),
    );
}

const HERE: [&str; 8] =
    ["", "here", "home", "my city", "my location", "current", "current location", "local"];

fn meteo(ctx: &ToolCtx, host: &str, path: &str, params: &[(&str, String)]) -> Res<Value> {
    let key = format!("weather:{host}:{params:?}");
    if let Some(data) = ctx.core.cache.get(&key) {
        return Ok(data);
    }
    let mut req = Req::get(format!("https://{host}.open-meteo.com/v1/{path}"));
    for (k, v) in params {
        req = req.query(k, v);
    }
    let data = ctx.core.net.json(&req)?;
    if !data.is_object() {
        bail!("The weather service sent an answer I could not read.");
    }
    ctx.core.cache.put(&key, data.clone(), 900.0);
    Ok(data)
}

/// The city named, else the configured one, else the one in memory; and what best_place needs.
fn city(a: &Args, ctx: &ToolCtx) -> Res<(String, Near)> {
    let named = a.str("city");
    let named = if HERE.contains(&named.to_lowercase().as_str()) { "" } else { &named };
    let memory = || ctx.services.memory.get()?.get("identity", "city");
    let saved = ["city", "default_city"].into_iter().map(|key| ctx.core.config.str(key));
    let saved = saved.into_iter().find(|c| !c.is_empty()).or_else(memory).unwrap_or_default();
    let (city, near) = whose(named, saved.trim());
    if city.is_empty() {
        bail!("For which city?");
    }
    Ok((city, near))
}

/// (coordinates for the forecast calls, "Name, Country")
fn locate(ctx: &ToolCtx, (city, near): &(String, Near)) -> Res<([(&'static str, String); 3], String)> {
    let (name, region) = split_city(city);
    let params = [("name", name.to_owned()), ("count", "10".to_owned())];
    let found = meteo(ctx, "geocoding-api", "search", &params)?;
    let Some(hit) = best_place(&found, region, near) else {
        bail!("I could not find '{city}'.");
    };
    let (Some(lat), Some(lon)) = (hit["latitude"].as_f64(), hit["longitude"].as_f64()) else {
        bail!("The weather service sent an answer I could not read.");
    };
    let place: Vec<&str> =
        ["name", "country"].iter().filter_map(|k| hit[*k].as_str()).filter(|s| !s.is_empty()).collect();
    let at = [("latitude", lat.to_string()), ("longitude", lon.to_string()), ("timezone", "auto".into())];
    Ok((at, place.join(", ")))
}

/// Today's value of a daily series, or Null: the service sends null or [] at times.
fn first<'a>(day: &'a Value, key: &str) -> &'a Value {
    &day[key][0]
}

fn sky(code: f64) -> Option<&'static str> {
    Some(match code as i64 {
        _ if code.fract() != 0.0 => return None,
        0 => "clear",
        1 => "mostly clear",
        2 => "partly cloudy",
        3 => "overcast",
        45 | 48 => "foggy",
        51 => "light drizzle",
        53 => "drizzle",
        55 => "heavy drizzle",
        56 | 57 => "freezing drizzle",
        61 => "light rain",
        63 => "rain",
        65 => "heavy rain",
        66 | 67 => "freezing rain",
        71 => "light snow",
        73 => "snow",
        75 => "heavy snow",
        77 => "snow grains",
        80 => "light showers",
        81 => "showers",
        82 => "violent showers",
        85 => "snow showers",
        86 => "heavy snow showers",
        95 => "thunderstorm",
        96 | 99 => "thunderstorm with hail",
        _ => return None,
    })
}

fn weather_report(a: &Args, ctx: &ToolCtx) -> Res<String> {
    let day = a.choice("day", &["today", "tomorrow", "week"], "today")?;
    let (at, place) = locate(ctx, &city(a, ctx)?)?;
    match day.as_str() {
        "tomorrow" => return forecast(ctx, at, &place),
        "week" => return week(ctx, at, &place),
        _ => {}
    }
    let mut params = vec![
        ("forecast_days", "1".to_owned()),
        (
            "current",
            "temperature_2m,apparent_temperature,weather_code,wind_speed_10m,relative_humidity_2m".into(),
        ),
        ("daily", "temperature_2m_max,temperature_2m_min,precipitation_probability_max".into()),
    ];
    params.extend(at);
    let data = meteo(ctx, "api", "forecast", &params)?;
    let (now, day) = (&data["current"], &data["daily"]);
    let Some(temperature) = now["temperature_2m"].as_f64() else {
        bail!("The weather service has no reading for that place just now.");
    };
    let mut text = format!("{place}: {temperature:.0} degrees Celsius");
    if let Some(word) = now["weather_code"].as_f64().and_then(sky) {
        text += &format!(" and {word}");
    }
    if let Some(feels) = now["apparent_temperature"].as_f64() {
        text += &format!(", feels like {feels:.0}");
    }
    let mut parts = vec![];
    if let (Some(high), Some(low)) =
        (first(day, "temperature_2m_max").as_f64(), first(day, "temperature_2m_min").as_f64())
    {
        parts.push(format!("high {high:.0}, low {low:.0}"));
    }
    if let Some(rain) = first(day, "precipitation_probability_max").as_f64() {
        parts.push(format!("{rain:.0}% chance of rain"));
    }
    if !parts.is_empty() {
        text += &format!(". Today: {}", parts.join(", "));
    }
    if let Some(wind) = now["wind_speed_10m"].as_f64() {
        text += &format!(". Wind {wind:.0} km/h");
    }
    if let Some(humidity) = now["relative_humidity_2m"].as_f64() {
        text += &format!(", humidity {humidity:.0}%");
    }
    Ok(text + ".")
}

/// Tomorrow, by the clock of the place.
fn forecast(ctx: &ToolCtx, at: [(&'static str, String); 3], place: &str) -> Res<String> {
    let daily =
        "weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max,wind_speed_10m_max";
    let mut params = vec![("forecast_days", "2".to_owned()), ("daily", daily.into())];
    params.extend(at);
    let data = meteo(ctx, "api", "forecast", &params)?;
    let day = |key: &str| data["daily"][key][1].as_f64();
    let (Some(high), Some(low)) = (day("temperature_2m_max"), day("temperature_2m_min")) else {
        bail!("The weather service has no forecast for that place just now.");
    };
    let mut text = format!("{place} tomorrow: ");
    if let Some(word) = day("weather_code").and_then(sky) {
        text += &format!("{word}, ");
    }
    text += &format!("high {high:.0}, low {low:.0} degrees Celsius");
    if let Some(rain) = day("precipitation_probability_max") {
        text += &format!(", {rain:.0}% chance of rain");
    }
    if let Some(wind) = day("wind_speed_10m_max") {
        text += &format!(", wind up to {wind:.0} km/h");
    }
    Ok(text + ".")
}

/// Seven days from today, one line each.
fn week(ctx: &ToolCtx, at: [(&'static str, String); 3], place: &str) -> Res<String> {
    let daily = "weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max";
    let mut params = vec![("forecast_days", "7".to_owned()), ("daily", daily.into())];
    params.extend(at);
    let data = meteo(ctx, "api", "forecast", &params)?;
    let daily = &data["daily"];
    let mut lines = vec![];
    for (i, date) in daily["time"].as_array().into_iter().flatten().enumerate() {
        let day = |key: &str| daily[key][i].as_f64();
        let date = date.as_str().and_then(|d| d.parse::<chrono::NaiveDate>().ok());
        let (Some(date), Some(high), Some(low)) =
            (date, day("temperature_2m_max"), day("temperature_2m_min"))
        else {
            continue; // a gap in the data is no day of zero degrees
        };
        let mut line = format!("{}: ", date.format("%A %-d %B"));
        if let Some(word) = day("weather_code").and_then(sky) {
            line += &format!("{word}, ");
        }
        line += &format!("high {high:.0}, low {low:.0}");
        if let Some(rain) = day("precipitation_probability_max") {
            line += &format!(", {rain:.0}% chance of rain");
        }
        lines.push(line);
    }
    if lines.is_empty() {
        bail!("The weather service has no forecast for that place just now.");
    }
    Ok(format!("{place}, degrees Celsius.\n{}", lines.join("\n")))
}

fn air_quality(a: &Args, ctx: &ToolCtx) -> Res<String> {
    let (at, place) = locate(ctx, &city(a, ctx)?)?;
    let mut params = vec![("current", "us_aqi,pm2_5".to_owned())];
    params.extend(at.clone());
    let air = meteo(ctx, "air-quality-api", "air-quality", &params)?;
    let mut params = vec![("forecast_days", "1".to_owned())];
    params.extend(at);
    params.push(("daily", "sunrise,sunset,uv_index_max,precipitation_probability_max".into()));
    let data = meteo(ctx, "api", "forecast", &params)?;
    let (air, day) = (&air["current"], &data["daily"]);
    let mut parts = vec![];
    if let Some(aqi) = air["us_aqi"].as_f64() {
        let bands = [
            (50.0, "good"),
            (100.0, "moderate"),
            (150.0, "unhealthy for sensitive people"),
            (200.0, "unhealthy"),
            (300.0, "very unhealthy"),
        ];
        let word = bands.iter().find(|b| aqi <= b.0).map_or("hazardous", |b| b.1);
        let fine = match &air["pm2_5"] {
            v if v.is_number() => format!(" (PM2.5 {} µg/m³)", json!(v)),
            _ => String::new(),
        };
        parts.push(format!("air quality index {aqi:.0}, {word}{fine}"));
    }
    if let Some(uv) = first(day, "uv_index_max").as_f64() {
        parts.push(format!("highest UV index {uv:.0}"));
    }
    if let Some(rain) = first(day, "precipitation_probability_max").as_f64() {
        parts.push(format!("{rain:.0}% chance of rain"));
    }
    // no sunrise or sunset in polar summer and winter: the service sends null
    for key in ["sunrise", "sunset"] {
        if let Some(when) = first(day, key).as_str().filter(|s| !s.is_empty()) {
            let tail = when.char_indices().rev().nth(4).map_or(when, |(i, _)| &when[i..]);
            parts.push(format!("{key} {tail}"));
        }
    }
    if parts.is_empty() {
        bail!("The weather service has no readings for that place just now.");
    }
    Ok(format!("{place} today: {}.", parts.join("; ")))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use alfred_core::Res;
    use alfred_core::services::Memory;
    use alfred_core::testkit::TestBed;
    use serde_json::{Value, json};

    fn paris() -> Value {
        json!({"results": [
            {"name": "Paris", "country": "France", "country_code": "FR", "admin1": "Ile-de-France",
             "latitude": 48.85, "longitude": 2.35},
            {"name": "Paris", "country": "United States", "country_code": "US", "admin1": "Texas",
             "latitude": 33.66, "longitude": -95.55},
        ]})
    }

    fn meteo_bed() -> TestBed {
        let bed = TestBed::with(super::register);
        bed.net.on_json("geocoding-api.open-meteo.com/v1/search", paris());
        bed.net.on_json(
            "api.open-meteo.com/v1/forecast",
            json!({
                "current": {"temperature_2m": 27.4, "apparent_temperature": 29.1, "weather_code": 2,
                            "wind_speed_10m": 9.2, "relative_humidity_2m": 40},
                "daily": {"temperature_2m_max": [31.2], "temperature_2m_min": [19.4],
                          "precipitation_probability_max": [20], "uv_index_max": [7.6],
                          "sunrise": ["2026-12-26T07:02"], "sunset": ["2026-12-26T18:05"]},
            }),
        );
        bed.net.on_json(
            "air-quality-api.open-meteo.com/v1/air-quality",
            json!({"current": {"us_aqi": 112, "pm2_5": 40.1}}),
        );
        bed
    }

    fn sent(bed: &TestBed, part: &str, key: &str) -> Vec<String> {
        let sent = bed.net.sent.lock();
        sent.iter()
            .filter(|r| r.url.contains(part))
            .filter_map(|r| r.query.iter().find(|q| q.0 == key).map(|q| q.1.clone()))
            .collect()
    }

    #[test]
    fn weather_reports_and_caches() {
        let bed = meteo_bed();
        let out = bed.call("weather_report", json!({"city": "Paris"}));
        assert_eq!(
            out,
            "Paris, France: 27 degrees Celsius and partly cloudy, feels like 29. Today: high 31, \
             low 19, 20% chance of rain. Wind 9 km/h, humidity 40%."
        );
        assert_eq!(bed.call("weather_report", json!({"city": "Paris"})), out);
        assert_eq!(bed.net.sent.lock().len(), 2);
        assert_eq!(sent(&bed, "forecast", "latitude"), ["48.85"]);
    }

    #[test]
    fn tomorrow_is_the_second_day() {
        let bed = meteo_bed();
        bed.net.on_json(
            "api.open-meteo.com/v1/forecast",
            json!({"daily": {"weather_code": [0, 63], "temperature_2m_max": [31.2, 24.6],
                             "temperature_2m_min": [19.4, 17.0], "precipitation_probability_max": [20, 80],
                             "wind_speed_10m_max": [9.0, 22.4]}}),
        );
        assert_eq!(
            bed.call("weather_report", json!({"city": "Paris", "day": "Tomorrow"})),
            "Paris, France tomorrow: rain, high 25, low 17 degrees Celsius, 80% chance of rain, wind up to 22 km/h."
        );
        assert_eq!(sent(&bed, "forecast", "forecast_days"), ["2"]);
        assert!(
            bed.call("weather_report", json!({"city": "Paris", "day": "friday"})).starts_with("Unknown day")
        );
        bed.net.on_json("api.open-meteo.com/v1/forecast", json!({"daily": {"temperature_2m_max": [31.2]}}));
        assert!(
            bed.call("weather_report", json!({"city": "Paris, Texas", "day": "tomorrow"}))
                .contains("no forecast")
        );
    }

    #[test]
    fn a_week_has_a_line_for_each_day_with_data() {
        let bed = meteo_bed();
        bed.net.on_json(
            "api.open-meteo.com/v1/forecast",
            json!({"daily": {"time": ["2026-12-27", "2026-12-28", "2026-12-29"], "weather_code": [0, 63, 3],
                             "temperature_2m_max": [31.2, null, 24.6], "temperature_2m_min": [19.4, 17.0, 17.0],
                             "precipitation_probability_max": [20, 80, null]}}),
        );
        assert_eq!(
            bed.call("weather_report", json!({"city": "Paris", "day": "week"})),
            "Paris, France, degrees Celsius.\nSunday 27 December: clear, high 31, low 19, 20% chance of rain\n\
             Tuesday 29 December: overcast, high 25, low 17"
        );
        assert_eq!(sent(&bed, "forecast", "forecast_days"), ["7"]);
    }

    #[test]
    fn the_region_after_the_comma() {
        let bed = meteo_bed();
        let out = bed.call("weather_report", json!({"city": "Paris, Texas"}));
        assert!(out.starts_with("Paris, United States:"));
        assert_eq!(sent(&bed, "geocoding", "name"), ["Paris"]);
        assert_eq!(sent(&bed, "forecast", "latitude"), ["33.66"]);
    }

    struct Home;
    impl Memory for Home {
        fn get(&self, category: &str, key: &str) -> Option<String> {
            ((category, key) == ("identity", "city")).then(|| "Lyon".into())
        }
        fn save(&self, _: &str, _: &str, _: &str) -> Res<String> {
            Ok(String::new())
        }
        fn forget(&self, _: &str, _: &str) -> Res<bool> {
            Ok(false)
        }
        fn search(&self, _: &str, _: usize) -> Vec<(String, String, String)> {
            vec![]
        }
        fn prompt_block(&self) -> String {
            String::new()
        }
        fn section(&self, _: &str, default: Value) -> Value {
            default
        }
        fn set_section(&self, _: &str, _: Value) -> Res<()> {
            Ok(())
        }
    }

    #[test]
    fn city_falls_back_to_config_then_memory() {
        let bed = meteo_bed();
        assert_eq!(bed.call("weather_report", json!({"city": "here"})), "For which city?");
        assert!(bed.net.sent.lock().is_empty());
        bed.services.memory.set(Arc::new(Home));
        bed.call("weather_report", json!({"city": "here"}));
        assert_eq!(sent(&bed, "geocoding", "name").last().unwrap(), "Lyon");
        bed.core.config.set("city", "Nice".into()).unwrap();
        bed.call("weather_report", json!({"city": "my city"}));
        assert_eq!(sent(&bed, "geocoding", "name").last().unwrap(), "Nice");
    }

    #[test]
    fn failures_are_sentences() {
        let bed = TestBed::with(super::register);
        let ask = |city: &str| bed.call("weather_report", json!({"city": city}));
        bed.net.on_error("open-meteo.com", "I could not reach geocoding-api.open-meteo.com.");
        assert_eq!(ask("Paris"), "I could not reach geocoding-api.open-meteo.com.");
        bed.net.on_json("geocoding-api", json!({"generationtime_ms": 0.4}));
        assert_eq!(ask("Atlantis"), "I could not find 'Atlantis'.");
        bed.net.on_json("geocoding-api", paris());
        bed.net.on_bytes("api.open-meteo.com/v1/forecast", 503, b"");
        assert_eq!(ask("Paris, France"), "api.open-meteo.com answered 503.");
        bed.net.on_json("api.open-meteo.com/v1/forecast", json!({"current": {}, "daily": null}));
        assert!(ask("Paris, France").contains("no reading"));
    }

    #[test]
    fn air_quality_sentence_and_cache() {
        let bed = meteo_bed();
        let out = bed.call("air_quality", json!({"city": "Paris"}));
        assert_eq!(
            out,
            "Paris, France today: air quality index 112, unhealthy for sensitive people (PM2.5 \
             40.1 µg/m³); highest UV index 8; 20% chance of rain; sunrise 07:02; sunset 18:05."
        );
        assert_eq!(bed.call("air_quality", json!({"city": "Paris"})), out);
        assert_eq!(bed.net.sent.lock().len(), 3);
    }

    #[test]
    fn air_quality_wording_nulls_and_outage() {
        for (aqi, word) in
            [(12, "good"), (100, "moderate"), (180, "unhealthy"), (250, "very unhealthy"), (420, "hazardous")]
        {
            let bed = meteo_bed();
            bed.net.on_json("air-quality-api", json!({"current": {"us_aqi": aqi, "pm2_5": null}}));
            let out = bed.call("air_quality", json!({"city": "Paris"}));
            assert!(out.contains(&format!("air quality index {aqi}, {word};")), "{out}");
        }
        let bed = meteo_bed();
        bed.net.on_json(
            "api.open-meteo.com/v1/forecast",
            json!({"daily": {"sunrise": [null], "sunset": null, "uv_index_max": [null],
                             "precipitation_probability_max": []}}),
        );
        assert_eq!(
            bed.call("air_quality", json!({"city": "Paris"})),
            "Paris, France today: air quality index 112, unhealthy for sensitive people (PM2.5 \
             40.1 µg/m³)."
        );
        bed.net.on_error("air-quality-api", "I could not reach air-quality-api.open-meteo.com.");
        assert_eq!(
            bed.call("air_quality", json!({"city": "Paris, Texas"})),
            "I could not reach air-quality-api.open-meteo.com."
        );
    }
}
