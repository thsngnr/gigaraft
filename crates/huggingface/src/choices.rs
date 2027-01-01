// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Turns the file list of a GGUF repository into the choices a person has.
//!
//! Such repositories contain the same model many times, stored with different precision.
//! Everything here is read from file names; nothing is claimed that the names do not say.

use std::collections::HashMap;

use crate::RepoFile;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Model,
    /// Lets a model understand pictures. Useless alone.
    Vision,
    /// Changes the behavior of a model. Useless alone.
    Adapter,
    /// A small helper that makes a model faster. Useless alone.
    Draft,
}

#[derive(Clone, Debug)]
pub struct Choice {
    pub kind: Kind,
    /// The file name without extension, precision and part number. Equal for the same model.
    pub model: String,
    /// For example `Q4_K_M`. Missing if the name does not say it.
    pub label: Option<String>,
    /// Bits per number, roughly.
    pub bits: Option<u8>,
    /// The folder in the repository, to tell apart choices with the same label.
    pub folder: String,
    /// Positions in the list of files. More than one if the model is split into parts.
    pub files: Vec<usize>,
    pub size: u64,
    /// False if parts are missing in the repository.
    pub complete: bool,
}

/// Number and count.
type Part = (u32, u32);

/// Sorted by kind, then model, then size. Files that are no choice are left out.
pub fn choices(files: &[RepoFile]) -> Vec<Choice> {
    let mut found: Vec<(String, Choice, Vec<Part>)> = Vec::new();
    for (position, file) in files.iter().enumerate() {
        let (folder, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
        let Some(stem) = strip_extension(name) else { continue };
        let Some(kind) = kind(folder, stem) else { continue };
        let (stem, part) = split_part(stem);
        // The same model can be there twice: in one piece and in parts.
        let key = format!("{folder}/{stem}/{}", part.1);
        let at = found.iter().position(|(other, ..)| *other == key).unwrap_or_else(|| {
            let (model, label, bits) = split_label(stem);
            let choice = Choice {
                kind,
                model,
                label,
                bits,
                folder: folder.into(),
                files: Vec::new(),
                size: 0,
                complete: true,
            };
            found.push((key, choice, Vec::new()));
            found.len() - 1
        });
        let (_, choice, parts) = &mut found[at];
        choice.files.push(position);
        choice.size += file.size;
        parts.push(part);
    }
    for (_, choice, parts) in &mut found {
        parts.sort_unstable();
        let count = parts[0].1;
        choice.complete = parts.len() == count as usize
            && parts.iter().copied().eq((1..=count).map(|n| (n, count)));
        choice.files.sort_by(|a, b| files[*a].path.cmp(&files[*b].path));
    }
    let mut choices: Vec<Choice> = found.into_iter().map(|(_, choice, _)| choice).collect();
    choices.sort_by_cached_key(|c| (c.kind, c.model.to_lowercase(), c.size));
    choices
}

/// The choice that can be selected in advance: the only one, or the usual precision if there is
/// no doubt about which model and which file it is.
pub fn suggested(choices: &[Choice]) -> Option<usize> {
    if has_several_models(choices) {
        return None;
    }
    only(choices, |c| c.kind == Kind::Model)
        .or_else(|| only(choices, |c| c.kind == Kind::Model && is_usual(c)))
        .filter(|at| choices[*at].complete)
}

/// The choice that shows best how large the model is: the usual precision or what comes closest.
/// Nothing if there are several models. One or two odd files next to a whole series are none.
/// Also nothing if the series itself cannot be had, because then the odd files say nothing.
pub fn typical(choices: &[Choice]) -> Option<usize> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for choice in choices.iter().filter(|c| c.kind == Kind::Model) {
        *counts.entry(choice.model.to_lowercase()).or_default() += 1;
    }
    let (main, count) = counts.iter().max_by_key(|(_, count)| **count)?;
    if counts.iter().any(|(model, other)| model != main && other * 3 > *count) {
        return None;
    }
    let distance = |choice: &Choice| {
        let label = choice.label.as_deref().unwrap_or_default();
        match (is_usual(choice), choice.bits) {
            (true, _) => u8::from(label != "Q4_K_M"),
            (false, Some(4)) => {
                if label.contains("Q4_K") {
                    2
                } else {
                    3
                }
            }
            (false, Some(bits)) => 4 + bits.abs_diff(4),
            (false, None) => u8::MAX,
        }
    };
    (0..choices.len())
        .filter(|at| choices[*at].kind == Kind::Model && choices[*at].complete)
        .filter(|at| choices[*at].model.to_lowercase() == *main)
        .min_by_key(|at| (distance(&choices[*at]), std::cmp::Reverse(choices[*at].size)))
}

/// The picture file that fits, if there is no doubt about it.
pub fn suggested_vision(choices: &[Choice]) -> Option<usize> {
    if has_several_models(choices) {
        return None;
    }
    only(choices, |c| c.kind == Kind::Vision)
        .or_else(|| only(choices, |c| c.kind == Kind::Vision && c.label.as_deref() == Some("F16")))
        .filter(|at| choices[*at].complete)
}

fn is_usual(choice: &Choice) -> bool {
    matches!(choice.label.as_deref(), Some("Q4_K_M" | "UD-Q4_K_M" | "AD-Q4_K_M"))
}

fn has_several_models(choices: &[Choice]) -> bool {
    let mut models = choices.iter().filter(|c| c.kind == Kind::Model).map(|c| &c.model);
    models.next().is_some_and(|first| models.any(|other| !other.eq_ignore_ascii_case(first)))
}

fn only(choices: &[Choice], condition: impl Fn(&Choice) -> bool) -> Option<usize> {
    let mut matching = (0..choices.len()).filter(|at| condition(&choices[*at]));
    matching.next().filter(|_| matching.next().is_none())
}

fn strip_extension(name: &str) -> Option<&str> {
    let at = name.len().checked_sub(5)?;
    name.is_char_boundary(at).then(|| name.split_at(at)).and_then(|(stem, extension)| {
        (extension.eq_ignore_ascii_case(".gguf") && !stem.is_empty()).then_some(stem)
    })
}

/// `None` for files that only the maker of the model needs.
fn kind(folder: &str, stem: &str) -> Option<Kind> {
    let folder = folder.rsplit('/').next().unwrap_or_default();
    let stem = stem.to_lowercase();
    let has_word = |word: &str| stem.split(['-', '_', '.']).any(|part| part == word);
    if stem.contains("imatrix") {
        None
    } else if stem.contains("mmproj") {
        Some(Kind::Vision)
    } else if has_word("lora") {
        Some(Kind::Adapter)
    } else if stem.starts_with("mtp-")
        || stem.starts_with("dflash")
        || stem.starts_with("dspark")
        || has_word("draft")
        || folder.eq_ignore_ascii_case("mtp")
    {
        Some(Kind::Draft)
    } else {
        Some(Kind::Model)
    }
}

/// `name-00002-of-00005` becomes `name` and (2, 5).
fn split_part(stem: &str) -> (&str, Part) {
    let number = |text: &str| {
        (text.len() == 5 && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse().ok())?
    };
    let parse = || {
        let (rest, count) = stem.rsplit_once("-of-")?;
        let (name, part) = rest.rsplit_once('-')?;
        Some((name, (number(part)?, number(count).filter(|count| *count > 0)?)))
    };
    parse().unwrap_or((stem, (1, 1)))
}

/// Cuts the precision out of the name.
fn split_label(stem: &str) -> (String, Option<String>, Option<u8>) {
    // Only ASCII changes, so positions stay valid.
    let upper = stem.to_ascii_uppercase();
    let separators = ['-', '_', '.'];
    let mut last = None;
    for (at, _) in upper.char_indices() {
        if (at == 0 || upper[..at].ends_with(separators))
            && let Some((length, bits)) = precision(&upper[at..])
            && (upper[at + length..].is_empty() || upper[at + length..].starts_with(separators))
        {
            last = Some((at, at + length, bits));
        }
    }
    let Some((mut start, end, bits)) = last else { return (stem.into(), None, None) };
    // Both mark a different way of choosing the precision of each layer.
    if upper[..start].ends_with("UD-") || upper[..start].ends_with("-AD-") {
        start -= 3;
    }
    let before = stem[..start].trim_end_matches(separators);
    let after = stem[end..].trim_start_matches(separators);
    let between = if before.is_empty() || after.is_empty() { "" } else { "-" };
    (format!("{before}{between}{after}"), Some(upper[start..end].into()), Some(bits))
}

/// Length and bits of a precision such as `Q4_K_M` or `BF16` at the beginning of the text.
fn precision(text: &str) -> Option<(usize, u8)> {
    const FIXED: [(&str, u8); 9] = [
        ("BF16", 16),
        ("FP16", 16),
        ("F16", 16),
        ("FP32", 32),
        ("F32", 32),
        ("MXFP4", 4),
        ("NVFP4", 4),
        ("INT8", 8),
        ("INT4", 4),
    ];
    if let Some((name, bits)) = FIXED.iter().find(|(name, _)| text.starts_with(name)) {
        return Some((name.len(), *bits));
    }
    let prefix = ["IQ", "PTQ", "PQ", "TQ", "Q"].into_iter().find(|p| text.starts_with(p))?;
    let bits = text[prefix.len()..].chars().next()?.to_digit(10).filter(|bits| *bits > 0)?;
    let mut length = prefix.len() + 1;
    while let Some(rest) = text[length..].strip_prefix('_') {
        let part = rest.split(['_', '-', '.']).next().unwrap_or_default();
        let known = matches!(part, "K" | "S" | "M" | "L" | "XL" | "XS" | "XXS" | "NL" | "P")
            || (part.len() == 1 && part.as_bytes()[0].is_ascii_digit());
        if !known {
            break;
        }
        length += 1 + part.len();
    }
    Some((length, bits as u8))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::Checksum;

    fn list(paths: &[&str]) -> Vec<Choice> {
        let file = |(at, path): (usize, &&str)| RepoFile {
            path: (*path).into(),
            size: 100 + at as u64,
            checksum: Checksum::GitBlob(String::new()),
            url: String::new(),
            folder: PathBuf::new(),
            name: String::new(),
        };
        choices(&paths.iter().enumerate().map(file).collect::<Vec<_>>())
    }

    #[test]
    fn reads_the_names_that_really_occur() {
        let read = |name: &str| {
            let (model, label, bits) = split_label(name);
            format!("{model} {} {}", label.unwrap_or("-".into()), bits.unwrap_or(0))
        };
        assert_eq!(read("Qwen3-8B-Q4_K_M"), "Qwen3-8B Q4_K_M 4");
        assert_eq!(read("Qwen4-35B-A3B-UD-Q4_K_XL"), "Qwen4-35B-A3B UD-Q4_K_XL 4");
        assert_eq!(read("model_q8_0"), "model Q8_0 8");
        assert_eq!(read("m-AD-IQ4_XS"), "m AD-IQ4_XS 4");
        assert_eq!(read("m-NVFP4"), "m NVFP4 4");
        assert_eq!(read("x.IQ2_XXS"), "x IQ2_XXS 2");
        assert_eq!(read("RVN-Q4_K_M-mtp"), "RVN-mtp Q4_K_M 4");
        assert_eq!(read("gpt-oss-20b-MXFP4"), "gpt-oss-20b MXFP4 4");
        assert_eq!(read("Bonsai-2-9B-PTQ1_0"), "Bonsai-2-9B PTQ1_0 1");
        assert_eq!(read("BF16"), " BF16 16");
        assert_eq!(read("Qwen3-0.6B"), "Qwen3-0.6B - 0");
        assert_eq!(read("Q4all-model"), "Q4all-model - 0");
        assert_eq!(read("Türkçe-İyi-Q5_K_S"), "Türkçe-İyi Q5_K_S 5");
        assert_eq!(read("M-Q4-猫_K"), "M-猫_K Q4 4");
        assert_eq!(read("M-Q4_猫"), "M-猫 Q4 4");
    }

    #[test]
    fn joins_the_parts_of_a_model() {
        let found = list(&[
            "Q8/m-Q8_0-00002-of-00002.gguf",
            "Q8/m-Q8_0-00001-of-00002.gguf",
            "m-Q4_K_M.gguf",
            "m-F16-00001-of-00003.gguf",
            "m-F16-00003-of-00003.gguf",
            "m.imatrix.gguf",
            "README.md",
        ]);
        let summary: Vec<_> =
            found.iter().map(|c| (c.label.as_deref().unwrap(), &c.files[..], c.complete)).collect();
        assert_eq!(
            summary,
            [("Q4_K_M", &[2][..], true), ("Q8_0", &[1, 0], true), ("F16", &[3, 4], false)]
        );
        assert_eq!(suggested(&found), Some(0));
    }

    #[test]
    fn suggests_only_without_doubt() {
        let pick = |paths: &[&str]| suggested(&list(paths)).is_some();
        assert!(pick(&["m-Q4_K_M.gguf", "m-Q8_0.gguf", "mmproj-F16.gguf", "mtp-m-Q4_K_M.gguf"]));
        assert!(pick(&["m-Q8_0.gguf", "mmproj-F16.gguf"]), "the only one");
        assert!(pick(&["m-UD-Q4_K_M.gguf", "m-Q8_0.gguf"]));
        assert!(!pick(&["m-UD-Q4_K_M.gguf", "m-Q4_K_M.gguf"]), "which one?");
        assert!(!pick(&["m-Q8_0.gguf", "m-Q5_K_M.gguf"]), "no usual precision");
        assert!(!pick(&["m-Q4_K_M.gguf", "new/m-Q4_K_M.gguf"]), "twice");
        assert!(!pick(&["m-7B-Q4_K_M.gguf", "m-1B-Q8_0.gguf"]), "two models");
        assert!(!pick(&["m-Q4_K_M-00001-of-00002.gguf"]), "incomplete");
        assert!(!pick(&[]));

        let vision = |paths: &[&str]| suggested_vision(&list(paths)).is_some();
        assert!(vision(&["m-Q8_0.gguf", "mmproj-m-Q8_0.gguf"]));
        assert!(vision(&["mmproj-BF16.gguf", "mmproj-F16.gguf"]));
        assert!(!vision(&["mmproj-a-F16.gguf", "mmproj-b-F16.gguf"]));
        assert!(!vision(&["m-Q8_0.gguf"]));
        assert!(!vision(&["a-Q8_0.gguf", "b-Q8_0.gguf", "mmproj-a-F16.gguf"]), "whose is it?");
    }

    #[test]
    fn finds_what_is_typical() {
        let find = |paths: &[&str]| typical(&list(paths)).map(|at| list(paths)[at].label.clone());
        let label = |text: &str| Some(Some(text.to_owned()));
        assert_eq!(find(&["m-Q8_0.gguf", "m-UD-Q4_K_M.gguf", "m-Q4_0.gguf"]), label("UD-Q4_K_M"));
        assert_eq!(find(&["m-Q8_0.gguf", "m-IQ4_XS.gguf", "m-Q4_K_S.gguf"]), label("Q4_K_S"));
        assert_eq!(find(&["m-Q8_0.gguf", "m-Q5_K_M.gguf", "m-Q2_K.gguf"]), label("Q5_K_M"));
        assert_eq!(find(&["m-Q8_0.gguf", "MTP/m-Q4_K_M.gguf"]), label("Q8_0"), "only a helper");
        assert_eq!(find(&["m-Q4_K_M-00001-of-00002.gguf", "m-Q8_0.gguf"]), label("Q8_0"));
        assert_eq!(find(&["m.gguf"]), Some(None));
        assert_eq!(find(&["a-Q4_K_M.gguf", "b-Q4_K_M.gguf"]), None);
        let series = ["m-Q8_0.gguf", "m-AD-Q4_K_M.gguf", "m-Q2_K.gguf", "m-4Bit-Fast.gguf"];
        assert_eq!(find(&series), label("AD-Q4_K_M"), "one odd file");
        assert_eq!(find(&["m-Q8_0.gguf", "dspark-m-Q4_K_M.gguf"]), label("Q8_0"), "a helper");
        let parts = ["m-Q4_K_M-00001-of-00002.gguf", "m-Q8_0-00001-of-00002.gguf"];
        assert_eq!(
            find(&[parts[0], parts[1], "rest/m-rest-Q8_0.gguf"]),
            None,
            "the rest is needed"
        );
        assert_eq!(find(&["README.md"]), None);
    }

    #[test]
    fn keeps_one_piece_and_parts_apart() {
        let found = list(&[
            "m-Q4_K_M.gguf",
            "m-Q4_K_M-00001-of-00002.gguf",
            "m-Q4_K_M-00002-of-00002.gguf",
        ]);
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|choice| choice.complete));
        assert_eq!(suggested(&found), None);
    }
}
