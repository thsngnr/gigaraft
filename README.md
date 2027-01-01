<p align="center"><img src="docs/logo/gigaraft.svg" width="96" alt=""></p>
<h1 align="center">Gigaraft</h1>
<p align="center">A free download manager for large AI models on Windows 11.<br>
It finishes big files on a bad connection, checks them, and helps you open them.</p>
<p align="center"><a href="https://gigaraft.com">gigaraft.com</a></p>

![Downloads: one model at 43 percent, another finished and verified](docs/store/en-US/1-downloads.png)

## Features

- **Goes on after a stop.** Progress is saved every second, and only after the data is on the
  disk. After a power cut, a crash or a lost network the download continues where it stopped.
- **Checks and repairs.** Every file is compared with the SHA-256 or Git hash that the site
  publishes. A damaged model is repaired without starting over.
- **Finds models** on Hugging Face and ModelScope, and lists what came out in the last 30 days.
- **Tells you if a model fits.** Text models show an estimate for your own graphics card.
- **Opens them.** Hands models to LM Studio, Ollama or ComfyUI without using the disk space twice,
  and explains where to click.
- **Keeps working in the background** with a queue, hours, a speed limit and "then turn off".
- **Models that need a login.** Your Hugging Face key stays in the Windows Credential Manager.
- **Works from the browser** with an optional extension for Chrome and Edge (not in the stores yet,
  see [`extension`](extension)). Nothing downloads before you press the button in Gigaraft.
- Downloads ordinary files too. The app speaks English and Turkish.

It does not download from video sites, bypass DRM or support torrents.

| | |
|---|---|
| ![Discover: new models with their sizes](docs/store/en-US/2-discover.png) | ![A model with five sizes to choose from](docs/store/en-US/3-model.png) |
| **Discover** new models, and see which ones fit your card | **Choose** a size, with a balanced one already selected |
| ![Library: a model that is intact](docs/store/en-US/5-library.png) | ![Graphics card: load, memory, temperature and power](docs/store/en-US/6-card.png) |
| **Library** of your models: check, repair, update, use | **Graphics card** load, memory and temperature, live |

## Status

The first version is on its way to the Microsoft Store. Until then, build it yourself. Gigaraft was
tested on Windows 11 with an NVIDIA RTX 5090 and an AMD integrated card. Reports from other
computers are welcome.

## Privacy

No account, no advertising, no tracking. Gigaraft talks to the sites you download from and search
on, and fetches a signed list of new models from `models.gigaraft.com`. Details are in the
[privacy policy](https://gigaraft.com/privacy).

## Build

You need Windows 11, [Rust](https://rustup.rs) 1.101 or newer and the .NET 11 SDK.

```powershell
.\build.ps1    # builds the engine and the window
.\run.cmd      # opens it; the download list stays in the folder "data"
cargo test     # runs the tests against a local server that cuts connections on purpose
```

| Folder | Contents |
|---|---|
| `crates/engine` | The download engine (Rust) |
| `crates/huggingface` | Hugging Face and ModelScope |
| `crates/service` | The background process: queue, library and tray icon |
| `crates/cli` | Command line for developers |
| `crates/test-server` | A server that misbehaves, for the tests |
| `app` | The window (C#, WinUI 3) |
| `extension` | The extension for Chrome and Edge, packed by `extension/build.ps1` |
| `site` | The website, gigaraft.com |

To try the extension, load the folder `extension` as an unpacked extension and let `gigaraft:` links open
your build: `extension\register.ps1 -Program <path of Gigaraft.exe>` (`-Remove` undoes it).

After a change to the packages, run `node licenses.mjs` to renew the list of their licenses.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). For help, open an issue or write to support@gigaraft.com.

## License

[GPL-3.0-only](LICENSE), with an additional permission for the Microsoft libraries that the window
needs. Details, and the rules for the name and logo, are in [NOTICE.md](NOTICE.md).

The models do not belong to Gigaraft, and each has its own license. Gigaraft is not affiliated with
Hugging Face, ModelScope, LM Studio, Ollama or ComfyUI.

If Gigaraft helps you, you can [support it](https://github.com/sponsors/thsngnr).
