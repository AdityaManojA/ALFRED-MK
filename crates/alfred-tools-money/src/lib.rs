//! Money tools.
mod currency;
mod market;
mod money;
#[cfg(test)]
mod tests_market;
#[cfg(test)]
mod tests_money;

use alfred_core::{Boot, Registry, Res};

/// Adds this crate's tools; called by install() and by the schema test.
pub fn register(reg: &mut Registry) {
    currency::register(reg);
    money::register(reg);
    market::register(reg);
}

pub fn install(boot: &mut Boot) -> Res<()> {
    let market = market::MarketService::new(boot.core.clone(), &boot.services);
    boot.services.market.set(market.clone());
    boot.services.put_ext(market.clone());
    boot.lifecycles.push(market);
    register(&mut boot.registry);
    Ok(())
}

#[cfg(test)]
mod tests {
    use alfred_core::json;
    use alfred_core::testkit::{TestBed, assert_matches_legacy, rt};

    /// The list grows with the crate: every tool named in RUST_ARCHITECTURE.md section 3.
    #[test]
    fn install_registers_every_tool_with_its_legacy_schema() {
        let mut bed = TestBed::new();
        bed.install(rt(), super::install).unwrap();
        let names = bed.registry.names();
        assert_eq!(
            names,
            ["budgets", "convert_currency", "expenses", "loans", "market_sentry", "subscriptions"]
        );
        assert_matches_legacy(&bed.registry, &bed.registry.names());
    }

    #[test]
    fn gemini_gets_exactly_this_json() {
        let mut bed = TestBed::new();
        bed.install(rt(), super::install).unwrap();
        let all = bed.registry.declarations();
        let got = all.iter().find(|d| d["name"] == "convert_currency").unwrap();
        let want = json!({
            "name": "convert_currency",
            "description": "Converts money between currencies at today's mid-market rate: 'what is 200 \
                            dirhams in rupees'. Never estimate a rate yourself.",
            "parameters": {"type": "OBJECT", "properties": {
                "amount": {"type": "NUMBER", "description": "Default 1."},
                "from_currency": {"type": "STRING", "description": "ISO code, e.g. AED."},
                "to_currencies": {"type": "ARRAY", "items": {"type": "STRING"},
                                  "description": "ISO codes, e.g. ['INR']."}},
                "required": ["from_currency", "to_currencies"]},
        });
        assert_eq!(got.to_string(), want.to_string()); // as text, so that the order counts
    }
}
