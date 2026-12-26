//! travel_time.
use alfred_core::net::{Req, UA};
use alfred_core::tool::{Args, Tool, ToolCtx, string};
use alfred_core::{Registry, Res, bail, text};
use serde_json::Value;

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "travel_time",
            "Road distance and driving time between two places: 'how long to drive from Pune to \
             Goa', 'how far is the airport'. Without live traffic. If the start is not said or \
             known, ask.",
            travel_time,
        )
        .param("start", string("Place or address with its city."))
        .param("end", string("Place or address with its city."))
        .required(&["start", "end"]),
    );
}

const MAP_DOWN: &str = "The map service is not answering just now.";
const NO_ROAD: &str = "I found no road between them.";

fn osm(ctx: &ToolCtx, url: &str, params: &[(&str, &str)]) -> Res<Value> {
    let key = format!("osm:{url}:{params:?}");
    if let Some(data) = ctx.core.cache.get(&key) {
        return Ok(data);
    }
    let mut req = Req::get(url).header("User-Agent", UA).timeout(10.0);
    for (k, v) in params {
        req = req.query(k, v);
    }
    let reply = ctx.core.net.send(&req)?;
    if reply.status == 400 {
        // the router's answer when no road joins the two places
        bail!("{NO_ROAD}");
    }
    let Some(data) = reply.json().filter(|d| reply.status < 400 && !d.is_null()) else {
        bail!("{MAP_DOWN}");
    };
    ctx.core.cache.put(&key, data.clone(), 86400.0);
    Ok(data)
}

/// (longitude, latitude, the map's name for it)
fn place(ctx: &ToolCtx, said: &str) -> Res<(f64, f64, String)> {
    let params = [("q", said), ("format", "jsonv2"), ("limit", "1")];
    let hits = osm(ctx, "https://nominatim.openstreetmap.org/search", &params)?;
    let Some(hit) = hits.as_array().and_then(|h| h.first()) else {
        bail!("I could not find '{said}' on the map. A nearby town or a fuller address may help.");
    };
    let number = |v: &Value| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok());
    let (Some(lon), Some(lat)) = (number(&hit["lon"]), number(&hit["lat"])) else {
        bail!("{MAP_DOWN}");
    };
    Ok((lon, lat, hit["display_name"].as_str().unwrap_or_default().to_owned()))
}

fn travel_time(a: &Args, ctx: &ToolCtx) -> Res<String> {
    let (from, to) = (place(ctx, &a.str("start"))?, place(ctx, &a.str("end"))?);
    let url =
        format!("https://router.project-osrm.org/route/v1/driving/{},{};{},{}", from.0, from.1, to.0, to.1);
    let found = osm(ctx, &url, &[("overview", "false")])?;
    let route = &found["routes"][0];
    // The router starts from the nearest road, even one across an ocean.
    let off_road = found["waypoints"]
        .as_array()
        .is_some_and(|w| w.iter().any(|w| w["distance"].as_f64().unwrap_or(0.0) > 5000.0));
    if route.is_null() || off_road {
        bail!("{NO_ROAD}");
    }
    let (Some(duration), Some(distance)) = (route["duration"].as_f64(), route["distance"].as_f64()) else {
        bail!("{MAP_DOWN}");
    };
    let minutes = (duration / 60.0).round_ties_even() as i64;
    let (h, m) = (minutes / 60, minutes % 60);
    let span = if h > 0 { format!("{h} h {m} min") } else { format!("{m} min") };
    Ok(format!(
        "{} km, about {span} by car on clear roads; live traffic is not included. From: {}. To: {}.",
        text::commas(distance / 1000.0, 0),
        from.2,
        to.2
    ))
}

#[cfg(test)]
mod tests {
    use alfred_core::net::UA;
    use alfred_core::testkit::TestBed;
    use serde_json::{Value, json};

    fn route() -> Value {
        json!({"routes": [{"distance": 443200.0, "duration": 28920.0}],
               "waypoints": [{"distance": 12.0}, {"distance": 40.5}]})
    }

    fn pune() -> Value {
        json!([{"lat": "18.52", "lon": "73.85", "display_name": "Pune, Maharashtra, India"}])
    }

    /// The fake matches on the URL only, so each place is looked up (and cached) on its own.
    fn maps(route: Value, status: u16) -> TestBed {
        let bed = TestBed::with(super::register);
        bed.net.on_bytes("router.project-osrm.org", status, route.to_string().as_bytes());
        for (said, found) in [
            ("Pune", pune()),
            ("Goa", json!([{"lat": "15.49", "lon": "73.82", "display_name": "Panaji, Goa, India"}])),
        ] {
            bed.net.on_json("nominatim", found);
            super::place(&bed.ctx(), said).unwrap();
        }
        bed
    }

    fn go(bed: &TestBed) -> String {
        bed.call("travel_time", json!({"start": "Pune", "end": "Goa"}))
    }

    #[test]
    fn happy_path_cache_and_user_agent() {
        let bed = maps(route(), 200);
        let out = go(&bed);
        assert_eq!(
            out,
            "443 km, about 8 h 2 min by car on clear roads; live traffic is not included. From: \
             Pune, Maharashtra, India. To: Panaji, Goa, India."
        );
        assert_eq!(go(&bed), out);
        let sent = bed.net.sent.lock();
        assert_eq!(sent.len(), 3);
        assert!(sent[2].url.ends_with("/driving/73.85,18.52;73.82,15.49"), "{}", sent[2].url);
        assert!(sent.iter().all(|r| r.headers.contains(&("User-Agent".into(), UA.into()))));
    }

    #[test]
    fn unknown_place_and_no_road() {
        let bed = TestBed::with(super::register);
        bed.net.on_json("nominatim", json!([]));
        assert!(go(&bed).starts_with("I could not find 'Pune' on the map."));
        let far = json!({"routes": route()["routes"],
                         "waypoints": [{"distance": 12.0}, {"distance": 900000.0}]});
        for (route, status) in [(far, 200), (json!({"routes": []}), 200), (route(), 400)] {
            assert_eq!(go(&maps(route, status)), "I found no road between them.");
        }
    }

    #[test]
    fn outage_sentences() {
        let bed = TestBed::with(super::register);
        bed.net.on_error("nominatim", "I could not reach nominatim.openstreetmap.org.");
        assert_eq!(go(&bed), "I could not reach nominatim.openstreetmap.org.");
        bed.net.on_bytes("nominatim", 503, b"busy");
        assert_eq!(go(&bed), super::MAP_DOWN);
        assert_eq!(go(&maps(json!({"routes": [{"distance": null}]}), 200)), super::MAP_DOWN);
    }
}
