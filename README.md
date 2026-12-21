<p align="center">
  <img src="src-tauri/icons/128x128.png" alt="Byte app icon" width="128" height="128" />
</p>

<h1 align="center">Byte</h1>

<p align="center"><strong>A hands-free voice assistant for Windows, built in Rust.</strong></p>

Ask Byte to open an app, find a file, play music, change a setting or answer a question, and it does it and replies out loud. By default everything runs on your PC: speech recognition, the AI model and the voice.

Start talking by saying the wake word, clicking the orb, or pressing **Ctrl+B**. A small floating orb shows when Byte is listening, thinking or speaking, and its controls appear when you hover over it.

## How it works

1. Byte captures audio from the microphone and detects when you have finished speaking.
2. It transcribes the recording with a speech recognition engine.
3. It sends the request to the configured language model.
4. It speaks the response using the configured speech engine.

Some voice interactions continue by listening for another request. You can also open the compact message input and hear Byte's reply aloud.

## AI models

### Local (default)

Byte runs on your device through [Ollama](https://ollama.com/download) and works with any Ollama model. Choose models in **Settings → Models → Local**: one model for conversation and tool calling, and a vision model for screen questions, or turn on **Use it for vision too** to run a single model that handles text, tools, and images. Install models with `ollama pull`; Settings lists what is installed.

Suggested models:

| Purpose | Model |
| --- | --- |
| Conversation and tool calling | `granite4.2:3b` |
| Screen understanding (vision) | `minicpm-v4.6:latest` |

```powershell
ollama pull granite4.2:3b
ollama pull minicpm-v4.6:latest
```

For desktop actions, pick a conversation model that supports tool calling.

### Cloud (optional)

Switch **Models** to **Cloud**, pick a provider and paste its API key:

| Provider | Default model | Get a key |
|---|---|---|
| OpenAI | `gpt-4.1-mini` | platform.openai.com/api-keys |
| Claude (Anthropic) | `claude-opus-5-5` | platform.claude.com |
| Gemini (Google AI Studio) | `gemini-4-hydrogen` | aistudio.google.com/apikey |
| OpenRouter | `openai/gpt-4.1-mini` (any model id from openrouter.ai/models) | openrouter.ai/keys |

One model handles conversation, tool calling, and screen analysis. Each provider's key is stored separately in Windows Credential Manager, never in the config file. In cloud mode your messages, and screenshots when you ask Byte to look at your screen, are sent to the provider you chose; speech recognition and the voice still run locally.

### Speech

Byte currently supports [Whisper](https://github.com/ggml-org/whisper.cpp) (`whisper-cli.exe` with a `ggml-*.bin` model) for speech recognition and Phonon TTS for speech. Phonon runs offline on the CPU and always speaks with its built-in Maeve voice (British English); its speaking speed can't be changed. Put Whisper in `%APPDATA%\Byte\models` and the whole Phonon folder (`phonon.exe` with its `_internal` and `model` folders) in `%APPDATA%\Byte\models\phonon`. You can also set their paths under `speech_tools` in `%APPDATA%\Byte\config\config.json` (`whisper_exe`, `whisper_model`, `phonon_exe`, and optionally `phonon_model`). To fix how a word is pronounced, add a line such as `Snaehath = Snay hath` to `lexicon.txt` next to `phonon.exe`.

## Desktop capabilities

Byte can open apps (including Microsoft Store apps), websites and folders, play music or videos on YouTube, search the web, minimize/maximize/close the window you're working in, change volume, brightness and media playback, read or copy clipboard text, show notifications, set spoken timers, report CPU/RAM/uptime, and answer questions about your screen. Looking at the screen always asks for a spoken "yes" first.

## Finding your files with Spotlight-Win

If [Spotlight-Win](https://snaehath.github.io/Win-Spotlight/) (version 0.6.2 or later) is installed and running, Byte uses its index to find and open the files on your PC:

| Say | Byte |
| --- | --- |
| "Open my latest resume" | Opens your most recently changed resume |
| "Play the latest music I generated with ACE Music in ComfyUI" | Plays the newest audio file from ComfyUI's output folder |
| "Play beyond the horizon from ComfyUI" | Plays that track |
| "Where is my latest resume?" | Shows the file in File Explorer |
| "Open my resume" | Asks which one if several files match |

**How it works.** The language model turns what you said into a search: words from the file's name, a type (audio, video, image or document), an optional folder or app name, and whether you want the latest one. Byte sends that search to Spotlight-Win, which looks only at file and folder names, filters by type and folder, and for "latest" sorts by the date the file was last changed. Byte doesn't read or understand what's inside your files: "ACE Music" finds your tracks because their file names start with `ace_music_flash`.

- If one file clearly fits, Byte opens it with its default app. If several fit, Byte names up to three and asks which one.
- Byte never runs programs or scripts found this way; it shows them in File Explorer instead.
- Byte also uses Spotlight-Win to find apps and folders when it has a confident match.
- The two apps talk over a local named pipe on your PC; nothing is sent over the network.

Without Spotlight-Win, everything else works as before: Byte still opens apps and folders with its own search, and tells you when a file search needs Spotlight-Win. **Settings → Finding files** shows whether it's connected.

Within one conversation Byte remembers the last few exchanges so follow-up questions work. This short-term context lives only in memory and resets after three idle minutes or a goodbye. Byte only saves your name and preferences when you ask it to remember them.

## Running in the background

Byte lives in the system tray. Left-click the tray icon to show the orb; right-click for Talk, Settings, the wake word switch, and Quit. Closing or hiding the orb (Ctrl+B) keeps Byte running in the tray, and launching Byte again brings the running copy forward. The optional first-run spoken greeting is off by default; set `first_run_greeting_enabled` to `true` to enable it.

## Project structure

- `ui/` contains the floating window interface, styles, interaction logic, and orb animation.
- `src-tauri/src/` contains the Rust application, audio pipeline, AI providers, configuration, memory, and desktop tools.
- `src-tauri/tauri.conf.json` contains Tauri application and window settings.
- `src-tauri/capabilities/` contains permissions granted to the interface.

## Requirements

- Windows 10 or 11
- Rust toolchain
- Ollama with at least one model installed, or an API key for OpenAI, Claude, Gemini or OpenRouter
- Whisper with a model file, and Phonon TTS (the supported speech engines)
- Optional: [Spotlight-Win](https://snaehath.github.io/Win-Spotlight/) 0.6.2 or later, to find and open your files

## Run

From the project folder:

```bash
cargo run --manifest-path src-tauri/Cargo.toml
```

## Build

Create a Windows installer from the project folder:

```powershell
Set-Location src-tauri
cargo tauri build
```

The app is named **Byte**. Its source icon is `src-tauri/icons/icon.png`; Tauri uses the `.ico` and platform-specific icon files in `src-tauri/icons/` when packaging the app.

Byte is an in-progress project. Available features depend on the current implementation and on which AI and speech services are installed and configured.
