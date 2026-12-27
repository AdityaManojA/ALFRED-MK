//! quick_translate.
use alfred_core::services::{Ask, llm_failed};
use alfred_core::tool::{Args, Tool, ToolCtx, string};
use alfred_core::{Registry, Res};

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "quick_translate",
            "Translates a longer or written text into another language. Accepts language names \
             ('French') or codes ('fr').",
            quick_translate,
        )
        .param("text", string("The text to translate."))
        .param("target_lang", string("Target language: full name ('French') or ISO code ('fr')."))
        .param("source_lang", string("Source language (optional). Auto-detected if omitted."))
        .required(&["text", "target_lang"]),
    );
}

fn language(raw: &str) -> String {
    let code = raw.to_lowercase();
    let known = match code.as_str() {
        "en" => "English",
        "fr" => "French",
        "de" => "German",
        "es" => "Spanish",
        "it" => "Italian",
        "pt" => "Portuguese",
        "ru" => "Russian",
        "ja" => "Japanese",
        "zh" => "Chinese (Simplified)",
        "ko" => "Korean",
        "ar" => "Arabic",
        "hi" => "Hindi",
        "tr" => "Turkish",
        "nl" => "Dutch",
        "pl" => "Polish",
        "sv" => "Swedish",
        "ta" => "Tamil",
        "te" => "Telugu",
        "mr" => "Marathi",
        _ => "",
    };
    if !known.is_empty() {
        return known.into();
    }
    // Python's str.title()
    let mut inside = false;
    code.chars()
        .map(|c| {
            let out = if inside { c.to_string() } else { c.to_uppercase().to_string() };
            inside = c.is_alphabetic();
            out
        })
        .collect()
}

fn quick_translate(a: &Args, ctx: &ToolCtx) -> Res<String> {
    let (target, source) = (language(&a.str("target_lang")), a.str("source_lang"));
    let origin = if source.is_empty() { String::new() } else { format!(" from {}", language(&source)) };
    let prompt = format!(
        "Translate the following text{origin} to {target}. Return ONLY the translation: no \
         explanation, no quotation marks, no preamble.\n\n{}",
        a.str("text")
    );
    let llm = ctx.services.llm.need()?;
    let out = llm.text(&Ask::fast(prompt)).unwrap_or_default();
    if out.trim().is_empty() {
        return Err(llm_failed(&*llm, format!("I could not translate that to {target} just now.")));
    }
    Ok(format!("In {target}: {}", out.trim()))
}

#[cfg(test)]
mod tests {
    use alfred_core::testkit::TestBed;
    use serde_json::json;

    #[test]
    fn a_used_up_quota_is_what_he_says() {
        let bed = TestBed::new();
        let bed = TestBed::with(super::register);
        *bed.llm.trouble.lock() = Some("The quota is used up.".into());
        let said = bed.call("quick_translate", json!({"text": "hi", "target_lang": "German"}));
        assert_eq!(said, "The quota is used up.");
    }

    #[test]
    fn makes_one_llm_call() {
        let bed = TestBed::with(super::register);
        bed.llm.reply("  Bonjour le monde  ");
        let args = json!({"text": "Hello world", "target_lang": "fr", "source_lang": "english"});
        assert_eq!(bed.call("quick_translate", args), "In French: Bonjour le monde");
        {
            let asked = bed.llm.asked.lock();
            assert_eq!(asked.len(), 1);
            assert!(asked[0].starts_with("Translate the following text from English to French."));
            assert!(asked[0].ends_with("\n\nHello world"));
        }
        assert_eq!(
            bed.call("quick_translate", json!({"text": "Hello", "target_lang": "klingon"})),
            "I could not translate that to Klingon just now."
        );
    }

    #[test]
    fn without_gemini() {
        let bed = TestBed::with(super::register);
        let ctx = alfred_core::tool::ToolCtx { services: Default::default(), ..bed.ctx() };
        let args = json!({"text": "Hello", "target_lang": "fr"});
        let out = bed.registry.call("quick_translate", args, &ctx, 4_000);
        assert_eq!(out.text, "Gemini is not available right now.");
    }
}
