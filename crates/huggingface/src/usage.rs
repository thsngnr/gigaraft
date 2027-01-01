// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! What a repository is good for on this computer: which programs open it, and which of its files
//! are needed for that.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{Repo, is_chat};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Way {
    /// A model to talk to, in the format that LM Studio and Ollama open.
    Chat,
    /// Pictures or videos in ComfyUI.
    Comfy,
    /// The same, but ComfyUI needs an extension for the format.
    ComfyGguf,
    /// Changes a picture model in ComfyUI and is nothing without it.
    ComfyAddon,
    /// Only for computers by Apple.
    Mac,
    /// The same, and there is probably a version to talk to for other computers.
    MacChat,
    /// A model to talk to, but for people who write programs.
    CodeChat,
    /// For people who write programs.
    Code,
    /// Changes another model and is nothing without it.
    Addon,
    Data,
    /// Nobody but the publisher can say.
    Special,
}

const PICTURES: [&str; 8] = [
    "text-to-image",
    "image-to-image",
    "image-text-to-image",
    "text-to-video",
    "image-to-video",
    "image-text-to-video",
    "video-to-video",
    "unconditional-image-generation",
];

fn extension(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or_default();
    name.rsplit_once('.').map(|(_, end)| end.to_lowercase()).unwrap_or_default()
}

/// How the files at these paths of the repository are used.
pub fn way(repo: &Repo, paths: &[&str]) -> Way {
    if repo.link.starts_with("datasets/") {
        return Way::Data;
    }
    let tagged = |wanted: &[&str]| {
        repo.tags.iter().any(|tag| wanted.iter().any(|name| tag.eq_ignore_ascii_case(name)))
    };
    let has = |wanted: &[&str]| paths.iter().any(|path| wanted.contains(&&*extension(path)));
    let in_repo = |name: &str| repo.files.iter().any(|file| file.path == name);
    let task = repo.task.as_deref().unwrap_or_default();
    let name = repo.name.to_lowercase();
    // Some publishers do not say what it is for, but their names for these are the same.
    let talks = is_chat(task)
        || (task.is_empty()
            && name.split(['-', '_', '/']).any(|part| ["instruct", "chat"].contains(&part)));
    let draws = PICTURES.contains(&task)
        || (!talks && tagged(&["comfyui", "diffusion-single-file", "diffusers"]));
    let adds = in_repo("adapter_config.json") || tagged(&["lora", "peft"]);
    if has(&["gguf"]) {
        // These only let another file see pictures.
        let is_helper = |path: &&str| path.to_lowercase().contains("mmproj");
        if paths.iter().filter(|path| extension(path) == "gguf").all(is_helper) {
            return Way::Addon;
        }
        return match (talks, draws) {
            (true, _) => Way::Chat,
            (_, true) => Way::ComfyGguf,
            _ => Way::Special,
        };
    }
    if tagged(&["mlx"]) || name.split(['-', '_', '/']).any(|part| part == "mlx") {
        return if talks { Way::MacChat } else { Way::Mac };
    }
    let single = ["safetensors", "sft", "ckpt"];
    if draws {
        // In the folders of Diffusers each part is called the same, and ComfyUI does not read them.
        let is_loose = |path: &&str| {
            single.contains(&&*extension(path))
                && (!in_repo("model_index.json") || !path.contains('/'))
        };
        return match paths.iter().any(is_loose) {
            true if adds => Way::ComfyAddon,
            true => Way::Comfy,
            false => Way::Code,
        };
    }
    if !has(&["safetensors", "bin", "pt", "pth"]) {
        return Way::Special;
    }
    if adds {
        return Way::Addon;
    }
    match (in_repo("config.json"), talks) {
        (true, true) => Way::CodeChat,
        (true, false) => Way::Code,
        _ => Way::Special,
    }
}

/// Which files make up the model, if there is no doubt: a repository can have the same model in
/// several formats or precisions, and then the person has to choose.
pub fn needed(repo: &Repo) -> Option<Vec<usize>> {
    let mut formats = BTreeSet::new();
    // By folder and model: how many parts there should be, and which ones are there.
    let mut models: BTreeMap<&str, BTreeMap<&str, Parts>> = BTreeMap::new();
    for file in &repo.files {
        let format = match &*extension(&file.path) {
            "safetensors" | "sft" => "safetensors",
            "bin" => "bin",
            "pt" | "pth" | "ckpt" => "pt",
            "onnx" | "onnx_data" => "onnx",
            "gguf" | "h5" | "msgpack" | "ot" | "tflite" | "mlmodel" | "pte" => "other",
            // Nobody knows what this is, and it would take long.
            _ if file.size > LARGE && !is_only_shown(&file.path) => return None,
            _ => continue,
        };
        formats.insert(format);
        let (folder, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
        let (model, part, count) = part(name);
        let parts = models.entry(folder).or_default().entry(model).or_default();
        parts.numbers.insert(part);
        parts.counts.insert(count);
    }
    let in_repo = |name: &str| repo.files.iter().any(|file| file.path == name);
    // These have a list of the folders that belong together. Others could be there as well.
    let belongs = |folder: &str| {
        (in_repo("model_index.json") && PARTS.iter().any(|part| folder.starts_with(part)))
            || (in_repo("modules.json")
                && (folder.is_empty() || folder.starts_with(|first: char| first.is_ascii_digit())))
    };
    let is_clear = formats.len() == 1
        && (models.len() == 1 || models.keys().all(|folder| belongs(folder)))
        && models.values().all(|names| names.len() == 1 && names.values().all(Parts::is_whole));
    is_clear
        .then(|| (0..repo.files.len()).filter(|at| !is_only_shown(&repo.files[*at].path)).collect())
}

/// Everything else is much smaller.
const LARGE: u64 = 100_000_000;

/// The folders of Diffusers, which can have a number at the end.
const PARTS: [&str; 10] = [
    "audio_vae",
    "connectors",
    "controlnet",
    "image_encoder",
    "prior",
    "text_encoder",
    "transformer",
    "unet",
    "vae",
    "vocoder",
];

#[derive(Default)]
struct Parts {
    numbers: BTreeSet<usize>,
    counts: BTreeSet<usize>,
}

impl Parts {
    fn is_whole(&self) -> bool {
        // Some count from 0, most from 1.
        self.counts.len() == 1 && self.counts.first() == Some(&self.numbers.len())
    }
}

/// `model-00001-of-00004.safetensors` is part 1 of 4 of `model`.
fn part(name: &str) -> (&str, usize, usize) {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let found = stem.rsplit_once("-of-").and_then(|(start, count)| {
        let (model, part) = start.rsplit_once('-')?;
        Some((model, part.parse().ok()?, count.parse().ok()?))
    });
    found.unwrap_or((name, 1, 1))
}

/// For the page of the site, and not read by any program.
fn is_only_shown(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or_default().to_lowercase();
    name == ".gitattributes"
        || name.starts_with("readme")
        || ["png", "jpg", "jpeg", "gif", "webp", "svg", "mp4", "pdf"].contains(&&*extension(&name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Checksum, RepoFile};

    fn repo(name: &str, task: &str, tags: &[&str], paths: &[&str]) -> Repo {
        let file = |path: &&str| RepoFile {
            path: (*path).into(),
            size: 1,
            checksum: Checksum::GitBlob(String::new()),
            url: String::new(),
            folder: Default::default(),
            name: String::new(),
        };
        Repo {
            name: name.into(),
            link: format!("{name}/tree/main"),
            commit: String::new(),
            needs_login: false,
            by_hand: false,
            license: None,
            task: (!task.is_empty()).then(|| task.into()),
            tags: tags.iter().map(|tag| (*tag).into()).collect(),
            files: paths.iter().map(file).collect(),
        }
    }

    fn way_of(repo: &Repo) -> Way {
        way(repo, &repo.files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>())
    }

    #[test]
    fn knows_which_program_opens_it() {
        let parts = ["config.json", "model.safetensors"];
        for (wanted, name, task, tags, paths) in [
            (Way::Chat, "o/m-GGUF", "text-generation", &[][..], &["m-Q4_K_M.gguf"][..]),
            (Way::ComfyGguf, "o/m-gguf", "text-to-image", &[], &["m-Q4_K_S.gguf"]),
            (Way::Special, "o/m-gguf", "text-to-speech", &[], &["m.gguf"]),
            (Way::Special, "o/m-gguf", "", &[], &["m.gguf"]),
            (Way::CodeChat, "google/gemma-3-1b-it", "text-generation", &[], &parts),
            (Way::CodeChat, "o/M-7B-Instruct-v0.3", "", &[], &parts),
            (Way::Code, "o/whisper", "automatic-speech-recognition", &[], &parts),
            (Way::MacChat, "o/m", "text-generation", &["mlx"], &parts),
            (Way::Mac, "o/w", "automatic-speech-recognition", &["mlx"], &parts),
            (Way::Addon, "o/m-GGUF", "image-text-to-text", &[], &["mmproj-F16.gguf"]),
            (Way::MacChat, "o/m-MLX-4bit", "text-generation", &[], &parts),
            (Way::Comfy, "o/m", "", &["comfyui"], &["split_files/vae/a.safetensors"]),
            (Way::Comfy, "o/xl", "text-to-image", &[], &["model_index.json", "xl.safetensors"]),
            (Way::Code, "o/d", "text-to-image", &[], &["model_index.json", "vae/a.safetensors"]),
            (Way::ComfyAddon, "o/l", "text-to-image", &["lora"], &["l.safetensors"]),
            (Way::Addon, "o/l", "text-generation", &["peft"], &["adapter_model.safetensors"]),
            (Way::Special, "o/x", "text-generation", &[], &["model.basalt"]),
        ] {
            assert_eq!(way_of(&repo(name, task, tags, paths)), wanted, "{name} {task} {paths:?}");
        }
        let mut data = repo("o/d", "", &[], &["a.parquet"]);
        data.link = "datasets/o/d/tree/main".into();
        assert_eq!(way_of(&data), Way::Data);
        assert_eq!(serde_json::to_string(&Way::CodeChat).unwrap(), "\"code-chat\"");
    }

    #[test]
    fn selects_the_files_only_if_there_is_no_doubt() {
        let needed = |paths: &[&str]| {
            let repo = repo("o/m", "", &[], paths);
            super::needed(&repo)
                .map(|all| all.into_iter().map(|at| paths[at].to_owned()).collect::<Vec<_>>())
        };
        assert_eq!(
            needed(&[".gitattributes", "README.md", "a.png", "config.json", "model.safetensors"]),
            Some(vec!["config.json".into(), "model.safetensors".into()])
        );
        let parts = ["model-00001-of-00002.safetensors", "model-00002-of-00002.safetensors"];
        assert_eq!(needed(&parts).unwrap().len(), 2);
        let folders = ["model_index.json", "unet/a.safetensors", "vae/a.safetensors"];
        assert_eq!(needed(&folders).unwrap().len(), 3);
        for unclear in [
            &["model.safetensors", "pytorch_model.bin"][..],
            &["model.safetensors", "model.fp16.safetensors"],
            &["model.safetensors", "onnx/model.onnx"],
            &["vae/a.safetensors", "loras/b.safetensors"],
            &["model-00001-of-00003.safetensors", "model-00003-of-00003.safetensors"],
            &["model_index.json", "unet/a.safetensors", "checkpoint-500/a.safetensors"],
            &["notes.txt"],
        ] {
            assert_eq!(needed(unclear), None, "{unclear:?}");
        }
        let mut odd = repo("o/m", "", &[], &["model.safetensors", "training.tar"]);
        assert!(super::needed(&odd).is_some());
        odd.files[1].size = LARGE + 1;
        assert_eq!(super::needed(&odd), None);
    }
}
