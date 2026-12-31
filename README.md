<p align="center">
  <img src="assets/icon.svg" width="96" height="96" alt="LocalContext icon">
</p>

<h1 align="center">LocalContext</h1>

<h3 align="center">Point at anything on your screen. Your local AI tells you what it is.</h3>

<p align="center">
  <img src="assets/badges/windows-10-plus.svg" alt="Windows 10 or later">
  <img src="assets/badges/rust-native.svg" alt="Native Rust">
  <img src="assets/badges/no-webview.svg" alt="No webview">
  <img src="assets/badges/mit.svg" alt="MIT license">
</p>

<p align="center">
  <strong>English</strong> · <a href="README.es.md">Español</a>
</p>

<p align="center">
  Interface in English, Spanish and Galician — follows the system by default; change it in Settings without restarting.
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> · <a href="#use-cases">Use cases</a> · <a href="#privacy">Privacy</a> · <a href="#configuration">Configuration</a>
</p>

![Demo: selecting a terminal error and asking about it](docs/img/demo-en.gif)

*Demo with fictional data and a fictional model.*

- **Your captures go only to the server you configure.** If it is on your machine, they never leave it. Web search is optional and off by default; when enabled, it only sends the query.
- **Lightweight**: about 1.13 MB executable in this release build.
- **It converses, not just describes**: ask a follow-up in the same chat.
- **Search history**: find any saved conversation by a word from its answers, its image text or your questions, and reopen it.
- **Works without vision**: text models get local Windows OCR instead of the image. The first capture checks by itself whether the model sees images and remembers the result for that endpoint and model, instead of trusting what the server declares; if it does not see, OCR is used.
- **Select text**: with a capture open, the **Select text** button shows the text read locally with Windows OCR first, and the AI reading below it when the model sees images. It is read-only, with **Copy all** and **Back**; nothing goes into the chat or the history.
- **HDR captures**: on a monitor with HDR enabled, the capture merges frames from an auxiliary process so scRGB content keeps its tones. If the auxiliary process cannot start or fails, if the selector cannot be excluded from the capture, or if the deadline runs out, it falls back to a plain `BitBlt` capture. Without an HDR monitor, `BitBlt` is used directly.

## Quick start

There is no prebuilt binary yet: build it from source.

1. **Build and run.** Requires Windows 10 or later and `rustup` with the `x86_64-pc-windows-gnu` target (no Windows SDK needed).

   ```powershell
   cargo build --release
   .\target\release\localcontext.exe
   ```

2. **Start a model server.** Any OpenAI-compatible server works, for example `llama-server` with vision:

   ```powershell
   llama-server -m model.gguf --mmproj mmproj.gguf --port 9931
   ```

   Without `--mmproj` the model is text-only and OCR is used. In Settings → Model, set the address (default `http://127.0.0.1:9931/v1`) and the model name. Vision is not taken on trust from the server: the first capture probes it and remembers the result, and OCR is used when the model does not see images.

3. **Capture.** Press `Ctrl+Shift+Space`, drag a rectangle and release. The app appears in the system tray. From the tray menu, **Capture full screen** captures a whole screen without dragging: pick one screen, or all of them when there are several.

## Several consultations

Each capture opens its own window, placed diagonally so it does not cover the title bar of the previous one. While you select the next area, the open windows (and Settings) are hidden so they do not appear in the capture; on success they return behind the new window, in the order they had, without taking focus, and if you cancel they return as they were. At most **20 consultations** can be open at once: with 20 open, a new capture is refused until you close one.

From the tray menu, **Open consultations** lists the open ones so you can bring any forward, and **Close all** closes them all; the history is kept, and at most one window is kept hidden and reusable. A left click on the tray icon always starts a new capture, whether or not consultations are open; a right click opens the menu. **Stop** stops only the answer (or the text reading) of the window where you press it, keeping what was already written; the other consultations keep going.

## Search history

In the **History** submenu of the tray menu, **Search history…**, just above **Delete history…**, opens a search over every saved conversation from the last 7 days. It looks in the AI answers, the text read from the image and your written questions. Case and accents do not matter, `ñ` counts as `n`, and with several words all of them must appear, in any order. Arrow keys move the selection without leaving the box, Enter (or double click) opens the conversation, Tab moves between the box and the list, and Esc closes the search.

## Use cases

The chat below uses fictional captures drawn by code, with short answers. To translate, the **Translate** button translates the text from the capture, read with OCR.

<table>
  <tr>
    <th align="center">Compiler error</th>
    <th align="center">Sign in another language</th>
    <th align="center">Chart</th>
  </tr>
  <tr>
    <td align="center"><img src="docs/img/caso-error-en.png" width="280" alt="Chat answering about a terminal error: E0599, the save method is missing"></td>
    <td align="center"><img src="docs/img/caso-traduccion-en.png" width="280" alt="Chat translating a sign in French"></td>
    <td align="center"><img src="docs/img/caso-grafico-en.png" width="280" alt="Chat reading a bar chart: January 42, February 58, March 51"></td>
  </tr>
  <tr>
    <td align="center">It names the missing method and the fix.</td>
    <td align="center">It translates the sign: open, Monday to Sunday, 9:00 a.m. to 6:00 p.m.</td>
    <td align="center">It reads the values and says February is the highest, with 58.</td>
  </tr>
</table>

## Screenshots

<table>
  <tr>
    <th align="center">Settings: model and vision</th>
    <th align="center">Settings: web search</th>
    <th align="center">Tray menu</th>
  </tr>
  <tr>
    <td align="center"><img src="docs/img/ajustes-modelo-vision-en-144dpi.png" width="320" alt="Settings: model and vision"></td>
    <td align="center"><img src="docs/img/ajustes-busqueda-en-144dpi.png" width="320" alt="Settings: web search"></td>
    <td align="center"><img src="docs/img/menu-resaltado-en-144dpi.png" width="320" alt="Tray menu with a highlighted entry"></td>
  </tr>
</table>

<p align="center"><em>Real screenshots of the interface. The gallery and the demo conversation use fictional data.</em></p>

## Privacy

| What | Where it goes | When |
| --- | --- | --- |
| Question and capture | The endpoint you configure (image, or OCR text) | When you send |
| Web search query (max. 300 characters) | The search provider you choose | Only if web search is enabled and the model calls `buscar_web` |
| Text searched in history | Never leaves this computer, and is never stored | — |
| Image or full OCR text | Never to a search provider | — |
| Links from the model | Your default browser | Only when you click |
| History and captures | Locally, in `%LOCALAPPDATA%\LocalContext` (or `LOCALCONTEXT_DATA`) | Deleted after 7 days |
| API keys | Stored encrypted with DPAPI, decryptable only by your Windows user | — |
| Diagnostics log (`diagnostics_log`, Settings > Capture, off by default) | Locally, in the data folder (`diagnostico.log`): one JSON line per turn with metadata only — model, whether an image was sent and its size, capture method, HTTP status and timings. Never captures, recognized text, questions, answers, queries, window titles, keys or headers. Rotates at 1 MB, expires after 7 days and is deleted with the history | Only when enabled |

Saving and copying always use the original size, not the version reduced for the model. The image sent to the model is reduced to at most 1568 px on its longest side.

## Configuration

Full reference: [`docs/CONFIGURACION.md`](docs/CONFIGURACION.md). Harness details: [`docs/ARNES.md`](docs/ARNES.md).

<details>
<summary>Harness</summary>

The harness decides what the model should not decide: the response mode, how many searches it may make, and how sources are cited.

| Mode | Max. searches | Max. rounds |
| --- | --- | --- |
| Fast | 1 | 2 |
| Contrast-checked | 3 | 4 |
| Direct action (translation) | 0 | 1 |

</details>

<details>
<summary>Development</summary>

```powershell
cargo test
cargo clippy --all-targets
cargo build --release
```

`Cargo.lock` is versioned. The target is `x86_64-pc-windows-gnu` and `windows` 0.58 ships prebuilt import libs.

The interface test `python tools\e2e.py target\release\localcontext.exe` opens windows and takes focus: only with explicit permission. The screenshots on this page are generated by `#[ignore]` tests that never show visible windows.

To regenerate all demo and README images in both languages with a single command, see [`docs/IMAGENES.md`](docs/IMAGENES.md): `python tools\demo.py --todo`.

</details>

## Limitations

- Windows only.
- Text-only OCR reads text; it does not identify objects or understand images.
- No endpoint or model configured, no answer; web search needs at least one configured provider.

## Contributing

Open an issue or a pull request. Run `cargo test` and `cargo clippy --all-targets` before submitting, and keep changes consistent with the surrounding code.
