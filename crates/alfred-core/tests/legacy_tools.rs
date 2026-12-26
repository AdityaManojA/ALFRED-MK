//! spec/legacy_tools.json against the tool builder and the check every tool crate uses.
#![cfg(feature = "testkit")]
use alfred_core::testkit::{TestBed, assert_matches_legacy};
use alfred_core::tool::{Scheduling, array, boolean, integer, number, object, string, strings};
use alfred_core::{Map, Tool, Value, json};

#[test]
fn legacy_file_has_the_84_tools_and_the_check_bites() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../spec/legacy_tools.json");
    let spec: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(spec.as_object().unwrap().len(), 84);
    let bed = TestBed::with(|r| {
        r.add(Tool::new("budgets", "d", |_, _| Ok("")).param("action", string("x")).required(&["action"]))
    });
    for name in ["budgets", "lists", "no_such_tool"] {
        let check = std::panic::AssertUnwindSafe(|| assert_matches_legacy(&bed.registry, &[name]));
        assert!(std::panic::catch_unwind(check).is_err(), "{name}");
    }
}

#[test]
fn every_legacy_declaration_round_trips_through_the_builder() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../spec/legacy_tools.json");
    let spec: Map<String, Value> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let mut bed = TestBed::new();
    for (name, want) in &spec {
        let text: String = want["description"].as_str().unwrap().chars().take(400).collect();
        let mut t = Tool::new(name.clone().leak(), &text, |_, _| Ok(""));
        for (param, kind) in want["params"].as_object().unwrap() {
            let schema = match (kind.as_str().unwrap(), want["items"].get(param)) {
                ("STRING", None) => string("d"),
                ("NUMBER", None) => number("d"),
                ("INTEGER", None) => integer("d"),
                ("BOOLEAN", None) => boolean("d"),
                ("OBJECT", None) => object("d"),
                ("ARRAY", None) => strings("d"),
                ("ARRAY", Some(items)) => array(items.clone(), "d"),
                other => panic!("{name}.{param}: no builder for {other:?}"),
            };
            t = t.param(param, schema);
        }
        let required = want["required"].as_array().unwrap().iter();
        t = t.required(&required.map(|r| &*r.as_str().unwrap().to_owned().leak()).collect::<Vec<_>>());
        t = match want["behavior"].as_str() {
            None => t,
            Some("NON_BLOCKING") => t.non_blocking(),
            Some("BLOCKING") => t.declare_behavior(),
            other => panic!("{name}: no builder for {other:?}"),
        };
        t = match want["scheduling"].as_str() {
            None => t,
            Some("WHEN_IDLE") => t.scheduling(Scheduling::WhenIdle),
            other => panic!("{name}: no builder for {other:?}"),
        };
        bed.registry.add(t);
    }
    assert_matches_legacy(&bed.registry, &bed.registry.names());

    // And back: the JSON Gemini gets holds everything the spec file records.
    let declared = bed.registry.declarations();
    assert_eq!(declared.len(), 84);
    for d in declared {
        let name = d["name"].as_str().unwrap();
        let (mut kinds, mut items) = (json!({}), json!({}));
        for (param, schema) in d["parameters"]["properties"].as_object().unwrap() {
            kinds[param] = schema["type"].clone();
            if schema["type"] == "ARRAY" && schema["items"] != json!({"type": "STRING"}) {
                items[param] = schema["items"].clone();
            }
        }
        let want = &spec[name];
        // As text, so that the order of the parameters counts.
        assert_eq!(kinds.to_string(), want["params"].to_string(), "{name}");
        assert_eq!(items, want.get("items").cloned().unwrap_or(json!({})), "{name}");
        assert_eq!(d["parameters"]["required"], want["required"], "{name}");
        assert_eq!(d.get("behavior").unwrap_or(&Value::Null), &want["behavior"], "{name}");
        assert_eq!(d["parameters"]["type"], "OBJECT", "{name}");
    }
}

#[test]
fn array_items_are_checked_without_their_descriptions() {
    let card = json!({"type": "OBJECT", "required": ["question", "answer"],
        "properties": {"question": string("Front."), "answer": string("Back.")}});
    let bed = |cards: Value, items: Value| {
        TestBed::with(|r| {
            let words = |n, p: [&str; 2]| {
                Tool::new(n, "d", |_, _| Ok("")).param(p[0], string("d")).param(p[1], string("d"))
            };
            r.add(
                words("flashcards", ["action", "deck"])
                    .param("cards", cards)
                    .param("question", string("d"))
                    .param("correct", boolean("d"))
                    .required(&["action"]),
            );
            r.add(words("lists", ["action", "list_name"]).param("items", items).required(&["action"]));
        })
    };
    let bites = |b: &TestBed, name: &str| {
        let check = std::panic::AssertUnwindSafe(|| assert_matches_legacy(&b.registry, &[name]));
        std::panic::catch_unwind(check).is_err()
    };
    let good = bed(array(card, "d"), strings("d"));
    assert!(!bites(&good, "flashcards") && !bites(&good, "lists"));
    let bad = bed(strings("d"), array(json!({"type": "OBJECT"}), "d"));
    assert!(bites(&bad, "flashcards") && bites(&bad, "lists"));
}
