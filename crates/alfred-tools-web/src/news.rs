//! Headlines from Google News RSS, grounding when the feed has none.
use alfred_core::net::Req;
use alfred_core::services::NewsItem;
use alfred_core::text::squeeze;
use alfred_core::{Value, json};
use chrono::DateTime;
use quick_xml::Reader;
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::Event;
use scraper::Html;

use crate::search::{CACHE_S, WebSearch, host};

/// An empty query is the front page.
pub(crate) fn headlines(search: &WebSearch, query: &str, max_results: usize) -> Vec<NewsItem> {
    let found = feed(search, query, max_results).unwrap_or_default();
    if !found.is_empty() {
        return found;
    }
    let n = count(max_results);
    let key = format!("news:grounded:n={n}|q={}", query.to_lowercase());
    cached(search, &key).unwrap_or_else(|| {
        let items = grounded(search, if query.is_empty() { "world news today" } else { query }, n);
        keep(search, &key, &items);
        items
    })
}

/// Only the feed. None: it could not be read.
pub(crate) fn feed(search: &WebSearch, query: &str, max_results: usize) -> Option<Vec<NewsItem>> {
    let n = count(max_results);
    let key = format!("news:n={n}|q={}", query.to_lowercase());
    if let Some(hit) = cached(search, &key) {
        return Some(hit);
    }
    let url =
        if query.is_empty() { "https://news.google.com/rss" } else { "https://news.google.com/rss/search" };
    let mut req = Req::get(url).query("hl", "en-US").query("gl", "US").query("ceid", "US:en");
    if !query.is_empty() {
        req = req.query("q", query);
    }
    let items = search.source("news", req, |xml| xml.contains("<rss").then(|| parse_feed(xml, n)))?;
    keep(search, &key, &items);
    Some(items)
}

fn count(max_results: usize) -> usize {
    if max_results == 0 { 5 } else { max_results.min(10) }
}

fn cached(search: &WebSearch, key: &str) -> Option<Vec<NewsItem>> {
    let hit = search.core.cache.get(key)?;
    Some(hit.as_array().map(|rows| rows.iter().map(unpack).collect()).unwrap_or_default())
}

fn keep(search: &WebSearch, key: &str, items: &[NewsItem]) {
    if !items.is_empty() {
        search.core.cache.put(key, items.iter().map(pack).collect(), CACHE_S);
    }
}

/// "Headline (Source, published 26 Dec 2026)", with what is known.
pub(crate) fn line(item: &NewsItem) -> String {
    let day = DateTime::parse_from_rfc3339(&item.date).map(|d| d.format("published %-d %b %Y").to_string());
    let known: Vec<String> =
        [item.source.clone(), day.unwrap_or_default()].into_iter().filter(|s| !s.is_empty()).collect();
    if known.is_empty() { item.title.clone() } else { format!("{} ({})", item.title, known.join(", ")) }
}

fn grounded(search: &WebSearch, about: &str, n: usize) -> Vec<NewsItem> {
    let raw = search.grounded(&format!(
        "Latest news headlines today about {about}. {n} headlines, one per line, no commentary."
    ));
    raw.lines()
        .map(|l| l.trim_matches([' ', '\t', '\r', '-', '*', '•']))
        .map(|l| l.trim_start_matches(|c: char| " .)".contains(c) || c.is_ascii_digit()))
        .filter(|l| l.chars().count() > 12)
        .take(n)
        .map(|l| NewsItem { title: l.to_owned(), source: "Google".into(), ..Default::default() })
        .collect()
}

fn pack(i: &NewsItem) -> Value {
    json!([i.title, i.url, i.source, i.snippet, i.date])
}

fn unpack(v: &Value) -> NewsItem {
    let s = |n: usize| v[n].as_str().unwrap_or_default().to_owned();
    NewsItem { title: s(0), url: s(1), source: s(2), snippet: s(3), date: s(4) }
}

/// The items of an RSS feed; anything unreadable ends the list where it is.
fn parse_feed(xml: &str, n: usize) -> Vec<NewsItem> {
    let mut reader = Reader::from_str(xml);
    let (mut items, mut inside, mut field, mut text) = (vec![], false, String::new(), String::new());
    let mut row = NewsItem::default();
    while items.len() < n {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                if e.name().as_ref() == "item" {
                    (inside, row) = (true, NewsItem::default());
                }
                field = e.name().as_ref().to_owned();
                text.clear();
            }
            Ok(Event::Text(t)) => text.push_str(&t.xml10_content()),
            Ok(Event::CData(t)) => text.push_str(&t.xml10_content()),
            Ok(Event::GeneralRef(r)) => {
                if let Ok(Some(c)) = r.resolve_char_ref() {
                    text.push(c);
                } else if let Some(s) = resolve_predefined_entity(&r.xml10_content()) {
                    text.push_str(s);
                }
            }
            Ok(Event::End(e)) => {
                let name = e.name().as_ref().to_owned();
                if name == "item" {
                    inside = false;
                    if let Some(item) = finish(std::mem::take(&mut row)) {
                        items.push(item);
                    }
                } else if inside && name == field {
                    let value = squeeze(&text);
                    match name.as_str() {
                        "title" => row.title = value,
                        "link" => row.url = value,
                        "source" => row.source = value,
                        "pubDate" => row.date = value,
                        "description" => row.snippet = plain_text(&value),
                        _ => {}
                    }
                }
                text.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }
    items
}

fn finish(mut item: NewsItem) -> Option<NewsItem> {
    if !item.source.is_empty() {
        let tail = format!(" - {}", item.source);
        if let Some(head) = item.title.strip_suffix(&tail) {
            item.title = head.trim().to_owned();
        }
    } else {
        item.source = host(&item.url);
    }
    if let Ok(when) = DateTime::parse_from_rfc2822(&item.date) {
        item.date = when.to_rfc3339();
    }
    (!item.title.is_empty()).then_some(item)
}

fn plain_text(html: &str) -> String {
    squeeze(&Html::parse_fragment(html).root_element().text().collect::<Vec<_>>().join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::services::Search;
    use alfred_core::testkit::TestBed;

    fn feed(count: usize) -> String {
        let items: String = (1..=count)
            .map(|n| {
                format!(
                    "<item><title>Headline {n} &amp; more - Example News</title>\
                     <link>https://news.example.com/{n}</link>\
                     <pubDate>Sat, 26 Dec 2026 08:00:00 GMT</pubDate>\
                     <description>&lt;a href=\"x\"&gt;Body&lt;/a&gt;&amp;nbsp;&lt;b&gt;text&lt;/b&gt;</description>\
                     <source url=\"https://example.com\">Example News</source></item>"
                )
            })
            .collect();
        format!("<?xml version=\"1.0\"?><rss><channel><title>Feed</title>{items}</channel></rss>")
    }

    fn bed(body: &str) -> (TestBed, WebSearch) {
        let bed = TestBed::new();
        bed.net.on_text("news.google.com/rss", body);
        let search = WebSearch::new(bed.core.clone(), &bed.services);
        (bed, search)
    }

    #[test]
    fn shape_count_and_cache() {
        let (bed, s) = bed(&feed(8));
        let items = s.news("ai", 3).unwrap();
        assert_eq!(items.len(), 3);
        let want = NewsItem {
            title: "Headline 1 & more".into(),
            url: "https://news.example.com/1".into(),
            source: "Example News".into(),
            snippet: "Body text".into(),
            date: "2026-12-26T08:00:00+00:00".into(),
        };
        assert_eq!(items[0], want);
        assert_eq!(s.news("AI", 3).unwrap(), items);
        assert_eq!(bed.net.sent.lock().len(), 1);
        assert!(bed.llm.asked.lock().is_empty());
        s.news("", 1).unwrap();
        let last = bed.net.sent.lock().last().cloned().unwrap();
        assert_eq!(last.url, "https://news.google.com/rss");
        assert!(last.query.iter().all(|(k, _)| k != "q"));
    }

    #[test]
    fn an_unreadable_feed_falls_back_to_grounding() {
        let (bed, s) = bed("<html><body>Please enable <b>cookies</html>");
        bed.llm.reply("1. Rates held steady again\n2. A new rover lands on Mars\n\nok");
        let titles: Vec<String> = s.news("world", 5).unwrap().into_iter().map(|i| i.title).collect();
        assert_eq!(titles, ["Rates held steady again", "A new rover lands on Mars"]);
        assert_eq!(
            s.web("world", "news").unwrap(),
            "Rates held steady again (Google)\nA new rover lands on Mars (Google)"
        );
        assert!(s.headlines("world", 5).is_err(), "a check that nobody asked for");
        bed.net.on_error("news.google.com", "I could not reach news.google.com.");
        assert!(s.news("mars", 5).unwrap().is_empty());
    }

    #[test]
    fn hostile_feeds_do_not_break_the_parser() {
        for xml in
            ["", "<item>", "<rss><item><title>&bogus;&#0;</title></item>", "<<<>>>", "<item></x></item>"]
        {
            parse_feed(xml, 5);
        }
        let cdata = "<item><title><![CDATA[A <script> story]]></title></item>";
        assert_eq!(parse_feed(cdata, 5)[0].title, "A <script> story");
    }
}
