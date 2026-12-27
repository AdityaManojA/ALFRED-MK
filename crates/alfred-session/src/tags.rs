//! The app's bracketed tags, when the model copies one into what he says.

/// The app's own tags, as spec/prompt.txt explains them.
const TAGS: [&str; 14] = [
    "ALREADY_DONE",
    "ANNOUNCE",
    "Background Task Result",
    "CONFIRMATION_PENDING",
    "FILE_UPLOADED",
    "IMAGE SOURCE",
    "PROACTIVE_CHECK",
    "SCHEDULED_JOB",
    "SCREEN MONITOR CHECK",
    "STARTUP_BRIEFING",
    "SYSTEM_ALERT",
    "TOOL_STARTING",
    "VISION_ACTIVE",
    "WINDOW_CONTEXT",
];
/// No tag with what it holds is longer; an open bracket must not hide a whole reply.
const TAG_MAX: usize = 300;

/// What he said without the tags at its start, which the model sometimes copies. Of one that is still
/// coming in: nothing.
pub(crate) fn untagged(said: &str) -> &str {
    let text = said.trim_start();
    let Some(inner) = text.strip_prefix('[') else { return said };
    if !TAGS.iter().any(|t| inner.starts_with(t) || t.starts_with(inner)) {
        return said;
    }
    match inner.split_once(']') {
        Some((_, rest)) => untagged(rest),
        None if inner.len() > TAG_MAX => said,
        None => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_at_the_start_is_not_part_of_what_he_said() {
        for (said, want) in [
            ("[WINDOW_CONTEXT: Chrome - Shop] One moment.", " One moment."),
            (" [IMAGE SOURCE: SCREEN CAPTURE] [WINDOW_CONTEXT] It is 3%.", " It is 3%."),
            ("[", ""),
            ("[WIND", ""),
            ("[WINDOW_CONTEXT: Chr", ""),
            ("[sic] is Latin.", "[sic] is Latin."),
            ("Press [A] now.", "Press [A] now."),
            (" plain ", " plain "),
        ] {
            assert_eq!(untagged(said), want, "{said:?}");
        }
        let open = format!("[WINDOW_CONTEXT: {}", "word ".repeat(100));
        assert_eq!(untagged(&open), open, "a bracket that never closes hides nothing");
    }

    #[test]
    fn every_tag_of_the_prompt_is_known() {
        let prompt = include_str!("../../../spec/prompt.txt");
        let section = prompt.split_once("[TAGGED MESSAGES]").unwrap().1;
        let tags: Vec<&str> =
            section.lines().filter_map(|l| l.strip_prefix("- [")?.split_once(']')).map(|t| t.0).collect();
        assert!(tags.len() > 8);
        for tag in tags {
            assert!(TAGS.contains(&tag), "{tag}");
        }
    }
}
