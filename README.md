<p align="center">
  <img src="assets/icon.svg" width="96" height="96" alt="LocalContext icon">
</p>

<h1 align="center">LocalContext</h1>

<h3 align="center">Select anything on your screen. Ask your local AI.</h3>

<p align="center">A tiny, open-source Windows app that works with <strong>Ollama, LM Studio, llama.cpp, Unsloth</strong> and any OpenAI-compatible endpoint.</p>

<p align="center">
  <img src="assets/badges/windows-10-plus.svg" alt="Windows 10 or later">
  <img src="assets/badges/rust-native.svg" alt="Native Rust">
  <img src="assets/badges/no-webview.svg" alt="No webview">
  <img src="assets/badges/mit.svg" alt="MIT license">
</p>

<p align="center">
  <strong>English</strong> · <a href="README.es.md">Español</a>
</p>

<p align="center">Available in English, Spanish and Galician.</p>

<p align="center">
  <a href="https://github.com/onann/localcontext/releases/latest"><strong>Download for Windows</strong></a>
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> · <a href="#download-and-verification">Download and verification</a> · <a href="#features">Features</a> · <a href="#privacy">Privacy</a> · <a href="#license">License</a>
</p>

![Demo: selecting an area of the screen and asking about it](docs/img/demo.gif)

*The data in the demo is fictional.*

- **Private.** With a local model, your screenshots never leave your PC. No account, no telemetry.
- **Light.** A 1.5 MB app that idles at about 3 MB of RAM. No Electron, no webview. (Your model server runs separately.)
- **Simple.** Press `Ctrl+Shift+Space`, drag, ask.

## Quick start

1. **Download.** Install `LocalContext-Setup-<version>.exe` — it installs for your user only, with no administrator rights — or unzip the portable ZIP. Get both from [the latest release](https://github.com/onann/localcontext/releases/latest).

2. **Connect a model.** LocalContext talks to any server with an OpenAI-compatible API. Pick the server you use:

   <details>
   <summary>Ollama</summary>

   Endpoint: `http://localhost:11434/v1`

   </details>

   <details>
   <summary>LM Studio</summary>

   Endpoint: `http://localhost:1234/v1`

   </details>

   <details>
   <summary>llama.cpp</summary>

   Start the server with vision:

   ```powershell
   llama-server -m model.gguf --mmproj mmproj.gguf --port 9931
   ```

   Endpoint: `http://127.0.0.1:9931/v1`

   </details>

   <details>
   <summary>Unsloth</summary>

   Copy the address and the key from the Unsloth interface, under Settings → API. Use the address that ends in `/v1`.

   </details>

   <details>
   <summary>Other OpenAI-compatible servers</summary>

   Use any server that offers the OpenAI `/chat/completions` API. The API key is optional: leave it empty if the server does not ask for one.

   </details>

   In Settings → Model, enter the endpoint and the API key if needed, then pick a model from the list. The list comes from your server. If the model cannot see images, LocalContext uses OCR instead.

3. **Capture.** Press `Ctrl+Shift+Space`, drag a rectangle, and release. The app lives in the system tray. From the tray menu, **Capture full screen** takes a whole screen without dragging: choose one screen, or all of them.

## Download and verification

Download only from the official GitHub Releases page: [github.com/onann/localcontext/releases](https://github.com/onann/localcontext/releases). Each release includes the installer, the portable ZIP and SHA256SUMS.txt.

Before installing, verify the SHA-256 hash:

```powershell
Get-FileHash .\LocalContext-Setup-<version>.exe -Algorithm SHA256
```

The result must match the entry for that file in SHA256SUMS.txt.

## Windows SmartScreen

The v0.1.0 build is unsigned, so Windows may show a SmartScreen warning on first launch. This warning does not by itself mean the file is unsafe, but do not disable Windows protection to bypass it. Verify the hash first and continue only if you downloaded the file from the official GitHub Releases page and the hash matches.

## Use cases

The images below use fictional data.

<table>
  <tr>
    <th align="center">A compiler error</th>
    <th align="center">A sign in another language</th>
    <th align="center">A chart</th>
  </tr>
  <tr>
    <td align="center"><img src="docs/img/case-error.png" width="280" alt="Chat answering a question about a compiler error in a terminal"></td>
    <td align="center"><img src="docs/img/case-translate.png" width="280" alt="Chat translating a sign shown in the capture"></td>
    <td align="center"><img src="docs/img/case-chart.png" width="280" alt="Chat reading the values in a chart"></td>
  </tr>
</table>

The **Translate** button translates the text in the capture, read with OCR.

## Features

### Capture

- Drag a rectangle, or capture a full screen: one screen, or all screens when there are several.
- Change the shortcut in Settings. The default is `Ctrl+Shift+Space`.
- HDR monitors: the capture keeps HDR tones and falls back to a plain capture when the HDR path is not available. Without HDR, the plain path is used directly.
- Open windows are hidden while you drag, so they do not appear in the capture. Details in [docs/CONFIGURACION.md](docs/CONFIGURACION.md).

### Ask

- Each capture opens its own chat window. Ask follow-up questions in the same window.
- Each capture starts with an automatic question. Change or clear it with `auto_prompt` in [config.json](docs/CONFIGURACION.md).
- The **Translate** button translates the text in the capture.
- Up to 20 consultations can be open at once.
- **Stop** stops only the window where you press it, and keeps what was already written.
- Select a term in an answer and search it in your browser.

### Reading text without vision

- **Select text** shows the text read locally with Windows OCR first, then the AI reading below it when the model sees images. It is read-only, with **Copy all** and **Back**. It adds nothing to the chat.
- Vision is checked, not trusted: Settings has a **Check** button, and the first capture checks the model and remembers the result for that endpoint and model. If the model cannot see images, the OCR text is sent instead.

![Select text: local OCR first, AI reading below](docs/img/select-text.png)

### Saving and copying

- **Save**, **Save as…** and **Copy** use the original size, not the version reduced for the model. The version sent to the model is reduced to at most 1568 px on its longest side.
- **Save** writes to your Pictures folder under `LocalContext`, unless you set another default folder in **Save as…**.

### History and search

- Conversations are kept for 7 days, then deleted.
- The tray menu lists recent conversations and has **Delete history…** and **Search history…**.
- History search looks in answers, the text read from the image and your questions. Case and accents do not matter, `ñ` counts as `n`, and with several words all of them must appear, in any order.

<table>
  <tr>
    <th align="center">History in the tray menu</th>
    <th align="center">History search</th>
  </tr>
  <tr>
    <td align="center"><img src="docs/img/tray-history.png" width="320" alt="Tray menu with the History submenu open"></td>
    <td align="center"><img src="docs/img/search-history.png" width="320" alt="History search window with results"></td>
  </tr>
</table>

### Web search

- Off by default. When you turn it on, the model can look things up with Tavily, Firecrawl or Camofox, in the order you choose. If one provider fails, the next is tried.
- Only the query is sent — at most 300 characters. Never the image, never the full OCR text.
- Web search needs at least one configured provider.

### Start with Windows and languages

- **Start with Windows** in the tray menu starts the app at sign-in.
- Interface in English, Spanish and Galician. It follows Windows by default; change it in Settings without restarting.

<details>
<summary>Settings</summary>

<table>
  <tr>
    <th align="center">Model</th>
    <th align="center">Capture and chat</th>
    <th align="center">Web search</th>
  </tr>
  <tr>
    <td align="center"><img src="docs/img/settings-model.png" width="320" alt="Settings: endpoint, API key, model list and vision check"></td>
    <td align="center"><img src="docs/img/settings-capture.png" width="320" alt="Settings: shortcut, image sending, search engine for links, language and diagnostics log"></td>
    <td align="center"><img src="docs/img/settings-search.png" width="320" alt="Settings: web search providers, order and keys"></td>
  </tr>
</table>

- **Model:** endpoint, API key, model list and the vision check.
- **Capture and chat:** shortcut, whether to send the image when the model supports it, search engine for links, language, and the diagnostics log (off by default).
- **Web search:** providers, their order and their keys or addresses.

Full reference: [docs/CONFIGURACION.md](docs/CONFIGURACION.md). Harness details: [docs/ARNES.md](docs/ARNES.md).

</details>

## Privacy

| What | Where it goes | When |
| --- | --- | --- |
| Question and capture | The endpoint you configure (image, or OCR text) | When you send. If the endpoint is remote, the capture goes to that server |
| Web search query (max. 300 characters) | The search provider you choose | Only if web search is enabled and the model asks for a search |
| Text searched in history | Never leaves this computer, and is never stored | — |
| Image or full OCR text | Never to a search provider | — |
| Links from the model | Your default browser | Only when you click |
| History and captures | Locally, in `%LOCALAPPDATA%\LocalContext`, unencrypted | Deleted after 7 days |
| API keys | Stored encrypted with DPAPI, decryptable only by your Windows user | — |
| Diagnostics log | Locally, in the data folder (`diagnostico.log`), metadata only | Only when enabled in Settings |

The app sends no telemetry. It only connects to the endpoint you configure and, when web search is enabled, to your search providers. Links open in your browser when you click them. Details on the diagnostics log, HDR captures and window behaviour: [docs/CONFIGURACION.md](docs/CONFIGURACION.md).

## Resource use

Measured on Windows 11, idle in the tray: about 3 MB resident, 5 MB private, and 0% CPU. The executable is about 1.5 MB.

Usage rises while capturing and while the model answers. These figures do not include your model server, which runs separately.

## Frequently asked questions

- **Does it work offline?** Yes, with a local model server. Web search needs a connection, and only when you enable it.
- **Do I need a GPU?** No. The app itself needs no GPU; your model server decides what it needs.
- **Can I use a cloud API?** Yes, if it offers the OpenAI `/chat/completions` API and you have an API key. Your captures are then sent to that service. A chat subscription is not the same as an API key.
- **Does it work on Mac or Linux?** No. Windows 10 or later only.

## Limitations

- Windows 10 or later only.
- OCR reads text. It does not identify objects or understand images.
- Without an endpoint and a model configured, there is no answer. Web search needs at least one configured provider.

## Build from source

Requires `rustup` with the `x86_64-pc-windows-gnu` target. No Windows SDK needed.

```powershell
cargo test
cargo clippy --all-targets
cargo build --release
.\target\release\localcontext.exe
```

`Cargo.lock` is versioned. The `windows` 0.58 crate ships prebuilt import libraries.

## Contributing

Open an issue or a pull request. Run `cargo test` and `cargo clippy --all-targets` before submitting, and keep changes consistent with the surrounding code.

## License

MIT. See [LICENSE](LICENSE) and [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt).

The LocalContext name and logo identify this project. Forks should use a different name and logo.

Ollama, LM Studio, llama.cpp and Unsloth are trademarks of their respective owners. LocalContext is not affiliated with them.
