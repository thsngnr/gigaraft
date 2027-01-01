// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Turns names suggested by a server into safe Windows file names.

use percent_encoding::percent_decode_str;
use reqwest::Url;

const MAX_UTF16: usize = 180;

pub(crate) fn from_response(disposition: Option<&str>, url: &Url) -> String {
    disposition
        .and_then(from_disposition)
        .or_else(|| {
            let last = url.path_segments()?.next_back()?;
            Some(percent_decode_str(last).decode_utf8_lossy().into_owned())
        })
        .map_or_else(|| sanitize(""), |name| sanitize(&name))
}

fn from_disposition(header: &str) -> Option<String> {
    let mut plain = None;
    for (name, value) in parameters(header) {
        if name.eq_ignore_ascii_case("filename*") {
            let mut parts = value.splitn(3, '\'');
            let charset = parts.next()?;
            let encoded = parts.nth(1)?;
            if charset.eq_ignore_ascii_case("utf-8") {
                return Some(percent_decode_str(encoded).decode_utf8_lossy().into_owned());
            }
        } else if name.eq_ignore_ascii_case("filename") && plain.is_none() {
            plain = Some(value);
        }
    }
    plain.filter(|name| !name.is_empty())
}

/// Splits `attachment; a=b; c="d;e"` while respecting quoted strings.
fn parameters(header: &str) -> Vec<(String, String)> {
    let mut fields = vec![String::new()];
    let mut quoted = false;
    let mut chars = header.chars();
    while let Some(c) = chars.next() {
        let field = fields.last_mut().expect("never empty");
        match c {
            '"' => quoted = !quoted,
            '\\' if quoted => field.extend(chars.next()),
            ';' if !quoted => fields.push(String::new()),
            _ => field.push(c),
        }
    }
    fields
        .iter()
        .filter_map(|field| field.split_once('='))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .collect()
}

/// The last part of `name`, changed as little as possible to be a safe Windows file name.
pub fn sanitize(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut clean: String = base
        .chars()
        .filter(|c| !c.is_control() && !is_direction_mark(*c))
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') { '_' } else { c })
        .collect();
    // A leading dot is fine (`.gitattributes`); Windows drops trailing dots and spaces.
    clean = clean.trim_start().trim_end_matches([' ', '.']).to_owned();
    if clean.is_empty() {
        return "download".into();
    }

    let stem = clean.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix).is_some_and(|rest| {
            matches!(
                rest,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    };
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || numbered("COM")
        || numbered("LPT")
    {
        clean.insert(0, '_');
    }
    shorten(&clean)
}

/// Invisible marks that can make `exe.pdf` out of `fdp.exe` on screen.
fn is_direction_mark(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn shorten(name: &str) -> String {
    let units = |text: &str| text.encode_utf16().count();
    if units(name) <= MAX_UTF16 {
        return name.to_owned();
    }
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if units(&name[dot..]) <= 20 => name.split_at(dot),
        _ => (name, ""),
    };
    let mut short = String::new();
    let mut left = MAX_UTF16 - units(extension);
    for c in stem.chars() {
        if c.len_utf16() > left {
            break;
        }
        left -= c.len_utf16();
        short.push(c);
    }
    short.truncate(short.trim_end_matches([' ', '.']).len());
    short + extension
}

/// `file.zip`, `file (1).zip`, `file (2).zip` and so on.
pub(crate) fn numbered(name: &str, attempt: u32) -> String {
    if attempt == 0 {
        return name.to_owned();
    }
    match name.rfind('.') {
        Some(dot) if dot > 0 => format!("{} ({attempt}){}", &name[..dot], &name[dot..]),
        _ => format!("{name} ({attempt})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(disposition: Option<&str>, url: &str) -> String {
        from_response(disposition, &Url::parse(url).unwrap())
    }

    #[test]
    fn uses_the_url_when_there_is_no_header() {
        assert_eq!(named(None, "https://e.com/a/My%20File.zip?token=1"), "My File.zip");
        assert_eq!(named(None, "https://e.com/"), "download");
        assert_eq!(named(None, "https://e.com/%2e%2e%2f%2e%2e%2fevil.exe"), "evil.exe");
    }

    #[test]
    fn reads_content_disposition() {
        let url = "https://e.com/x";
        assert_eq!(named(Some("attachment; filename=\"a;b.zip\""), url), "a;b.zip");
        assert_eq!(named(Some("attachment; filename=plain.iso"), url), "plain.iso");
        assert_eq!(
            named(
                Some("attachment; filename=\"x.txt\"; filename*=UTF-8''%C3%87al%C4%B1%C5%9Fma.txt"),
                url
            ),
            "Çalışma.txt"
        );
    }

    #[test]
    fn removes_dangerous_parts() {
        assert_eq!(sanitize("..\\..\\Windows\\evil.exe"), "evil.exe");
        assert_eq!(sanitize("a:b?.txt"), "a_b_.txt");
        assert_eq!(sanitize("CON.txt"), "_CON.txt");
        assert_eq!(sanitize("com1"), "_com1");
        assert_eq!(sanitize("COMPANY.txt"), "COMPANY.txt");
        assert_eq!(sanitize("name. . "), "name");
        assert_eq!(sanitize(".."), "download");
        assert_eq!(sanitize("invoice\u{202e}fdp.exe"), "invoicefdp.exe");
    }

    #[test]
    fn shortens_but_keeps_the_extension() {
        let short = sanitize(&format!("{}.tar.gz", "ş".repeat(400)));
        assert!(short.encode_utf16().count() <= MAX_UTF16);
        assert!(short.ends_with(".gz"));
    }

    #[test]
    fn numbers_duplicates() {
        assert_eq!(numbered("a.zip", 0), "a.zip");
        assert_eq!(numbered("a.zip", 2), "a (2).zip");
        assert_eq!(numbered("README", 1), "README (1)");
    }
}
