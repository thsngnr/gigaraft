<p align="center"><img src="docs/logo/gigaraft.svg" width="96" alt=""></p>
<h1 align="center">Gigaraft</h1>
<p align="center">A free download manager for large AI models on Windows 11.<br>
Resume interrupted downloads, verify and repair files, and open models in your favorite apps.</p>
<p align="center"><a href="https://gigaraft.com">gigaraft.com</a></p>

![Gigaraft is forcibly closed at 46% of a 2.5 GB model. When reopened, it resumes at 46% and verifies the finished file](docs/store/demo.gif)

<p align="center"><sub>A real download, sped up. Gigaraft is forcibly closed halfway, then opened again.</sub></p>

## Features

- **Resumes.** Progress is saved every second, and only after the data is on the disk. If the server
  allows it, a download continues from the last saved point after a power cut, a crash or a lost
  connection.
- **Verifies and repairs.** When the site publishes a SHA-256 or Git hash, the file is checked
  against it. A damaged model is repaired without starting over.
- **Finds models** on Hugging Face and ModelScope, and lists what came out in the last 30 days.
- **Tells you if a model fits.** Text models show an estimate for your own graphics card.
- **Opens them.** Adds models to LM Studio, Ollama or ComfyUI, without a second copy when both are
  on the same drive, and explains where to click.
- **Downloads in the background.** Queue downloads, set a schedule, limit the speed, or shut down
  the PC when everything is finished.
- **Finds the models you already have.** Scans a folder, looks up the files on Hugging Face and
  checks them against the originals. Nothing is moved, renamed or deleted.
- **Branches and tags.** Choose the version of a model. Each one gets its own folder.
- **Models that require signing in.** Sign in to Hugging Face in your browser. Windows keeps the
  sign-in encrypted, and it is sent only to Hugging Face.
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
your build: `.\extension\register.ps1 -Program "C:\path\to\Gigaraft.exe"` (`-Remove` undoes it).

After a change to the packages, run `node licenses.mjs` to renew the list of their licenses.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Small tasks to start with are marked
[good first issue](https://github.com/thsngnr/gigaraft/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22).
For help, ask in the [discussions](https://github.com/thsngnr/gigaraft/discussions) or write to
support@gigaraft.com.

## License

[GPL-3.0-only](LICENSE), with an additional permission for the Microsoft libraries that the window
needs. Details, and the rules for the name and logo, are in [NOTICE.md](NOTICE.md).

The models do not belong to Gigaraft, and each has its own license. Gigaraft is not affiliated with
Hugging Face, ModelScope, LM Studio, Ollama or ComfyUI.

If Gigaraft helps you, you can [support it](https://github.com/sponsors/thsngnr).
