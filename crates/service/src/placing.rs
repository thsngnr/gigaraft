// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Which ComfyUI folder a file belongs to, as the page of the model says it. This is only a
//! suggestion, the person decides.

use crate::apps::KINDS;

/// How far above a file its folder is looked for.
const REACH: usize = 40;
/// Whole models that are larger also have the tag "lora" (measured on 51 popular repositories).
const LARGEST_LORA: u64 = 4_000_000_000;

/// What the page of a repository says, without its links.
pub struct Page {
    lines: Vec<String>,
    /// The site calls all of it a LoRA. Written "LoRA" the tag also stands at whole models.
    is_lora: bool,
}

impl Page {
    pub fn new(text: &str, tags: &[String]) -> Self {
        let is_lora = tags.iter().any(|tag| tag == "lora");
        Self { lines: text.lines().map(without_links).collect(), is_lora }
    }

    pub fn suggest(&self, path: &str, size: u64) -> Option<&'static str> {
        let name = path.rsplit('/').next().unwrap_or(path);
        let mut told = Vec::new();
        for (at, line) in self.lines.iter().enumerate() {
            let Some(place) = mentions(line, name) else { continue };
            match folders(line)[..] {
                [kind] => told.push(kind),
                [] => told.extend(above(&self.lines[..at], line, place)),
                // This does not say which one is meant, and the rest of the page would be a guess.
                _ => return None,
            }
        }
        told.sort_unstable();
        told.dedup();
        if !told.is_empty() {
            return only(&told);
        }
        let is_lora = is_lora(name) || self.is_lora && size < LARGEST_LORA && !is_helper(name);
        // Where another file goes says nothing about this one.
        let general = self.lines.iter().filter(|line| !names_a_file(line));
        let mut all: Vec<_> = general.flat_map(|line| below_models(line)).collect();
        all.sort_unstable();
        all.dedup();
        match (only(&all), is_lora) {
            (Some("loras"), _) => Some("loras"),
            // Such pages often tell only where the model goes that the LoRA is for.
            (Some(_), true) => None,
            (Some(kind), false) => Some(kind),
            (None, true) if all.is_empty() => Some("loras"),
            (None, _) => None,
        }
    }
}

fn parts(name: &str) -> impl Iterator<Item = &str> {
    name.split(|c: char| !c.is_alphanumeric())
}

/// Not every name with these letters, for example "floral".
fn is_lora(name: &str) -> bool {
    parts(name).any(|part| {
        part.contains("LoRA")
            || ["lora", "loras"].iter().any(|word| part.eq_ignore_ascii_case(word))
    })
}

/// Comes along with a model of any kind.
fn is_helper(name: &str) -> bool {
    let helpers = ["ae", "vae", "clip", "encoder", "t5", "t5xxl"];
    parts(name).any(|part| helpers.iter().any(|word| part.eq_ignore_ascii_case(word)))
}

fn names_a_file(line: &str) -> bool {
    [".safetensors", ".gguf", ".sft", ".ckpt", ".pth"].iter().any(|end| {
        let mut found = line.match_indices(end);
        found.any(|(at, _)| line[..at].ends_with(|c: char| c.is_alphanumeric()))
    })
}

/// Where the line has this file name, but not as a part of a longer one.
fn mentions(line: &str, name: &str) -> Option<usize> {
    words(line, name).find(|at| {
        let goes_on =
            |next: [Option<char>; 2]| matches!(next, [Some('.'), Some(c)] if c.is_alphanumeric());
        let mut before = line[..*at].chars().rev();
        let mut after = line[at + name.len()..].chars();
        !goes_on([before.next(), before.next()]) && !goes_on([after.next(), after.next()])
    })
}

fn only(kinds: &[&'static str]) -> Option<&'static str> {
    match kinds {
        [kind] => Some(kind),
        _ => None,
    }
}

/// ComfyUI has two names for some folders.
fn usual(kind: &'static str) -> &'static str {
    match kind {
        "unet" => "diffusion_models",
        "clip" => "text_encoders",
        kind => kind,
    }
}

/// An address also has folders, but those of another place.
fn without_links(line: &str) -> String {
    let mut kept = String::with_capacity(line.len());
    for (at, piece) in line.split("http").enumerate() {
        let is_link = at > 0 && (piece.starts_with("://") || piece.starts_with("s://"));
        if is_link {
            let end = piece.find(|c: char| c.is_whitespace() || ")>\"'`]".contains(c));
            kept.push_str(&piece[end.unwrap_or(piece.len())..]);
        } else {
            if at > 0 {
                kept.push_str("http");
            }
            kept.push_str(piece);
        }
    }
    kept
}

/// Where `word` is in the line, but not as a part of a longer name.
fn words<'a>(line: &'a str, word: &'a str) -> impl Iterator<Item = usize> + 'a {
    let is_part = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
    line.match_indices(word).map(|(at, _)| at).filter(move |at| {
        !line[..*at].ends_with(is_part) && !line[at + word.len()..].starts_with(is_part)
    })
}

fn is_slash(c: char) -> bool {
    c == '/' || c == '\\'
}

/// The ComfyUI folders in a line of text.
fn folders(line: &str) -> Vec<&'static str> {
    named(line, |before, after| is_below_models(before) || after.starts_with(is_slash))
}

fn below_models(line: &str) -> Vec<&'static str> {
    named(line, |before, _| is_below_models(before))
}

fn is_below_models(before: &str) -> bool {
    before.ends_with(is_slash) && before.trim_end_matches(is_slash).ends_with("models")
}

fn named(line: &str, is_folder: impl Fn(&str, &str) -> bool) -> Vec<&'static str> {
    let is_there =
        |kind: &&str| words(line, kind).any(|at| is_folder(&line[..at], &line[at + kind.len()..]));
    let mut kinds: Vec<_> = KINDS.into_iter().filter(is_there).map(usual).collect();
    kinds.sort_unstable();
    kinds.dedup();
    kinds
}

/// Goes up from a file in a drawing of folders.
fn above(lines: &[String], line: &str, place: usize) -> Option<&'static str> {
    let before = &line[..place];
    if !before.starts_with(char::is_whitespace) && !before.contains(['│', '├', '└', '|']) {
        return None;
    }
    let mut depth = before.chars().count();
    for line in lines.iter().rev().take(REACH) {
        if line.trim_start().starts_with("```") {
            return None;
        }
        let is_name = |c: char| c.is_ascii_alphanumeric() || "_<.".contains(c);
        let Some(start) = line.find(is_name) else { continue };
        let column = line[..start].chars().count();
        if column >= depth {
            continue;
        }
        depth = column;
        let text = &line[start..];
        let end = text.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        let (folder, rest) = text.split_at(end.unwrap_or(text.len()));
        let rest = rest.trim_start_matches(is_slash).trim_start();
        let is_alone = rest.is_empty() || rest.starts_with(['#', '(', '<', '←', '-']);
        if let Some(kind) = KINDS.into_iter().find(|kind| *kind == folder && is_alone) {
            return Some(usual(kind));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn say(page: &str, path: &str) -> Option<&'static str> {
        Page::new(page, &[]).suggest(path, 1)
    }

    #[test]
    fn reads_a_drawing_of_folders() {
        let page = "Place the files:\n```\n📂 ComfyUI/\n├── 📂 models/\n│   ├── 📂 checkpoints/\n\
                    │   │   └── all.safetensors\n│   ├── 📂 text_encoders/\n│   │   ├── a.safetensors\n\
                    │   │   └── b.safetensors\n│   ├── 📂 other/\n│   │   └── c.safetensors\n\
                    │   └── 📂 unet/      # the model\n│       └── d.safetensors\n```\n";
        assert_eq!(say(page, "x/all.safetensors"), Some("checkpoints"));
        assert_eq!(say(page, "a.safetensors"), Some("text_encoders"));
        assert_eq!(say(page, "b.safetensors"), Some("text_encoders"));
        // Not the folder that happens to be above.
        assert_eq!(say(page, "c.safetensors"), None);
        assert_eq!(say(page, "d.safetensors"), Some("diffusion_models"));
        // A part of a longer name.
        assert_eq!(say(page, "ll.safetensors"), None);
    }

    #[test]
    fn reads_sentences() {
        let page = "Put `a.safetensors` into `ComfyUI/models/vae/`.\n\
                    `b.safetensors` goes to ComfyUI\\models\\clip\\ and not loras/.\n\
                    c.safetensors: https://example.com/models/vae/c.safetensors";
        assert_eq!(say(page, "a.safetensors"), Some("vae"));
        assert_eq!(say(page, "b.safetensors"), None, "two folders");
        assert_eq!(say(page, "c.safetensors"), None, "only a link");
        let page = "a.gguf goes to models/unet\na.gguf goes to models/vae";
        assert_eq!(say(page, "a.gguf"), None, "contradicts itself");
    }

    #[test]
    fn uses_the_only_folder_of_a_page() {
        let page = "Place the file in `ComfyUI/models/diffusion_models/` and load it.";
        assert_eq!(say(page, "m.safetensors"), Some("diffusion_models"));
        assert_eq!(say(page, "m-turbo-LoRA.safetensors"), None, "that is the other file");
        assert_eq!(say("models/vae models/loras", "m.safetensors"), None);
        assert_eq!(say("", "m.safetensors"), None);
        assert_eq!(say("ığüş 📂 │ ```", "m.safetensors"), None);
    }

    #[test]
    fn knows_a_lora() {
        let tags = ["lora".to_string()];
        assert_eq!(Page::new("", &tags).suggest("style.safetensors", 1), Some("loras"));
        assert_eq!(Page::new("", &tags).suggest("ae.safetensors", 1), None);
        assert_eq!(Page::new("", &tags).suggest("style.safetensors", 6_900_000_000), None);
        for name in
            ["x/Style-LoRA.safetensors", "style_lora_r64.safetensors", "MyLoRAv2.safetensors"]
        {
            assert_eq!(say("no folders here", name), Some("loras"), "{name}");
        }
        assert_eq!(say("", "floral.safetensors"), None);
        assert_eq!(say("", "flora.safetensors"), None);
        assert_eq!(Page::new("into models/vae/", &tags).suggest("style.safetensors", 1), None);
    }

    #[test]
    fn leaves_open_what_the_page_does_not_say() {
        let page = "Put style.safetensors in loras/, not models/checkpoints/.";
        assert_eq!(say(page, "style.safetensors"), None);
        assert_eq!(say("Put ae.safetensors in models/vae/", "flux.safetensors"), None);
        let page = "ema.model.safetensors in models/vae/\nmodel.safetensors.index in models/vae/";
        assert_eq!(say(page, "model.safetensors"), None);
        // The end of a sentence is not a part of the name.
        let page = "models/vae/ is for `model.safetensors`. models/vae/ has model.safetensors.";
        assert_eq!(say(page, "model.safetensors"), Some("vae"));
    }

    #[test]
    fn stays_quick_with_a_strange_page() {
        let start = std::time::Instant::now();
        let page = Page::new(&"https://x http ".repeat(130_000), &[]);
        assert_eq!(page.suggest("m.safetensors", 1), None);
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    }
}
