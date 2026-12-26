//! convert_currency: an HTTP tool with a cache.
use alfred_core::net::Req;
use alfred_core::text::{commas, head};
use alfred_core::tool::{number, string, strings};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, Value, bail};

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "convert_currency",
            "Converts money between currencies at today's mid-market rate: 'what is 200 dirhams in \
             rupees'. Never estimate a rate yourself.",
            convert,
        )
        .param("amount", number("Default 1."))
        .param("from_currency", string("ISO code, e.g. AED."))
        .param("to_currencies", strings("ISO codes, e.g. ['INR']."))
        .required(&["from_currency", "to_currencies"]),
    );
}

fn code(value: &str) -> Res<String> {
    let c = value.trim().to_uppercase();
    if c.len() != 3 || !c.bytes().all(|b| b.is_ascii_uppercase()) {
        bail!("'{value}' is not a three-letter currency code.");
    }
    Ok(c)
}

fn rates(ctx: &ToolCtx, base: &str) -> Res<Value> {
    let key = format!("fx:{base}");
    if let Some(hit) = ctx.core.cache.get(&key) {
        return Ok(hit);
    }
    let data = ctx.core.net.json(&Req::get(format!("https://open.er-api.com/v6/latest/{base}")))?;
    if data["result"] != "success" {
        bail!("I could not get exchange rates for {base}.")
    }
    ctx.core.cache.put(&key, data.clone(), 3600.0);
    Ok(data)
}

fn convert(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let base = code(&args.str("from_currency"))?;
    let targets = args.list("to_currencies").iter().map(|t| code(t)).collect::<Res<Vec<_>>>()?;
    if targets.is_empty() {
        bail!("Which currency should I convert to?")
    }
    let amount = args.num("amount", 1.0)?;
    let data = rates(ctx, &base)?;
    let (mut known, mut unknown) = (vec![], vec![]);
    for t in targets {
        match data["rates"][&t].as_f64() {
            Some(rate) => known.push(format!("{} {t}", commas(amount * rate, 2))),
            None => unknown.push(t),
        }
    }
    if known.is_empty() {
        return Ok(format!("I have no rate for {}.", unknown.join(", ")));
    }
    let day = head(data["time_last_update_utc"].as_str().unwrap_or("today"), 16).trim();
    let mut out = format!(
        "{} {base} = {} (mid-market rate of {day}; banks and cards charge a little more)",
        commas(amount, 2),
        known.join(", ")
    );
    if !unknown.is_empty() {
        out += &format!(". No rate for {}.", unknown.join(", "));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::json;
    use alfred_core::testkit::{TestBed, assert_matches_legacy};

    fn bed() -> TestBed {
        let bed = TestBed::with(register);
        bed.net.on_json("open.er-api.com/v6/latest/AED", json!({"result": "success",
            "time_last_update_utc": "Tue, 10 Mar 2026 00:00:01 +0000", "rates": {"INR": 22.7, "USD": 0.2723}}));
        bed
    }

    #[test]
    fn schema() {
        assert_matches_legacy(&bed().registry, &["convert_currency"]);
    }

    #[test]
    fn converts_and_caches_the_rates_for_an_hour() {
        let bed = bed();
        let args = json!({"amount": "200", "from_currency": "aed", "to_currencies": ["INR", "XYZ"]});
        let said = bed.call("convert_currency", args.clone());
        assert_eq!(
            said,
            "200.00 AED = 4,540.00 INR (mid-market rate of Tue, 10 Mar 2026; banks and \
                          cards charge a little more). No rate for XYZ."
        );
        bed.call("convert_currency", args.clone());
        assert_eq!(bed.net.sent.lock().len(), 1);
        bed.time.advance(3601.0);
        bed.call("convert_currency", args);
        assert_eq!(bed.net.sent.lock().len(), 2);
    }

    #[test]
    fn bad_input_is_a_sentence() {
        let bed = bed();
        assert_eq!(
            bed.call("convert_currency", json!({"from_currency": "dirham", "to_currencies": "INR"})),
            "'dirham' is not a three-letter currency code."
        );
        assert_eq!(bed.call("convert_currency", json!({"from_currency": "AED"})), "Missing: to_currencies.");
        bed.net.on_error("open.er-api.com", "I could not reach open.er-api.com.");
        assert_eq!(
            bed.call("convert_currency", json!({"from_currency": "AED", "to_currencies": ["INR"]})),
            "I could not reach open.er-api.com."
        );
    }
}
