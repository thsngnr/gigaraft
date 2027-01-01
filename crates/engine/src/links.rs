// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Finds download links in pasted text, link lists and simple CSV tables.

use std::collections::HashSet;

use reqwest::Url;

/// Every http(s) link once, in the order of the text. A comma or semicolon ends a link,
/// because tables use them between columns.
pub fn links_in_text(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '"' | '\'' | '<' | '>' | '|'))
        .filter_map(|word| {
            // `(https://…)` and `label=https://…`
            let start = word.find("https://").or_else(|| word.find("http://"))?;
            let mut link = word[start..].trim_end_matches('.');
            if word[..start].ends_with('(') {
                link = link.strip_suffix(')').unwrap_or(link);
            }
            let url = Url::parse(link).ok()?;
            Some(url.to_string())
        })
        .filter(|link| seen.insert(link.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::links_in_text;

    #[test]
    fn finds_links_in_lists_tables_and_sentences() {
        let text = "name,url,size\n\"a, b\",\"https://e.com/a.laz\",12\nhttps://e.com/b.laz;5\r\n\
                    See (http://e.com/c_(1).zip). Again: https://e.com/a.laz\nftp://e.com/d\n";
        assert_eq!(
            links_in_text(text),
            ["https://e.com/a.laz", "https://e.com/b.laz", "http://e.com/c_(1).zip"]
        );
        assert!(links_in_text("nothing here").is_empty());
    }
}
