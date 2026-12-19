# Agent Chat dictation

Speak a message to the agents instead of typing it. macOS system dictation
does not reach the viewer's own text fields, so the viewer records and
transcribes by itself, **on this computer**: the audio stays in memory and
goes through a pipe to a local Whisper. Nothing is written to disk and
nothing is sent over the network.

## Using it

Agent Chat needs the viewer started with MCP (`--mcp` or `AURORA_MCP=1`).

- **Hold Right Option** (Right Alt on Windows and Linux), speak, release.
  The words land in the Agent Chat input, which opens if it was closed.
  Check them, then press **Enter** or **Send**.
- Or **click the microphone** beside Send (under it in the AURYN // OPS
  look), speak, and click it again.
- While recording, the line under the input counts the seconds and shows
  the microphone level; "Writing it down…" follows until the text arrives.
- Pressing another key or clicking while the hotkey is held means it was
  used as a modifier (Option-click, Option+arrow): that recording is thrown
  away. Switching to another window while holding it does the same.
- A recording stops by itself after two minutes.

### With voice on

- **Nothing you dictate goes to voice.** The viewer stops transmitting
  while it records, even with an open microphone or push-to-talk held, and
  carries on as before once you stop.
- **The viewer's own sound is cancelled** from the recording with its own
  echo reference, so voice chat and music playing through the speakers are
  not transcribed. Voice's echo canceller keeps all of its reference.
- Dictation uses the input device, gain and noise suppression chosen in
  Preferences › Sound, with echo cancellation always on.

## Setting it up

Dictation runs [openai-whisper](https://github.com/openai/whisper) in the
Python it is installed in. On a Mac with Homebrew:

```bash
brew install openai-whisper
```

The viewer finds that Python from the `whisper` command's first line
(`/opt/homebrew/bin/whisper` or `/usr/local/bin/whisper`, then `PATH`). The
first use of a model downloads it once to `~/.cache/whisper`; after that it
works offline. The model loads when you start your first recording, so the
first transcription of a session takes a few seconds longer.

## Settings

In `settings.json` (`~/Library/Application Support/org.Aurora.AuroraViewer/settings.json` on macOS), under `"dictation"`, with the viewer closed:

| Setting | Default | What it does |
| :--- | :--- | :--- |
| `enabled` | `true` | The microphone button and the hotkey. |
| `hotkey` | `"AltRight"` | The key, by its key code name: `"AltRight"`, `"F13"`, `"Backquote"`, `"KeyD"`... Empty: the button only. A modifier key still works for its shortcuts; another key is kept for dictation. |
| `hold` | `true` | Hold the hotkey to record. `false`: press once to start and once to stop. |
| `auto_send` | `false` | Send the transcription at once instead of leaving it in the input. |
| `python` | `""` | The Python interpreter openai-whisper is installed in. Empty: found from the `whisper` command. |
| `model` | `"small.en"` | `"base.en"` is faster; `"medium.en"` or `"turbo"` is more accurate and slower. |
| `language` | `"en"` | The spoken language. Empty: Whisper guesses. |
| `prompt` | `""` | Words Whisper should expect: names it would otherwise misspell, separated by commas. |

## Testing

The unit tests (`cargo test -p aurora-viewer dictation`) cover the hotkey,
the resampling and silence check, finding the Python, the helper's
replies, and the echo reference copy (`cargo test -p aurora-audio
listener`). The end-to-end test speaks a sentence with macOS `say` and runs
it through the real helper and the Whisper installed on the computer:

```bash
AURORA_DICTATION_E2E=1 cargo test -p aurora-viewer dictation_e2e -- --nocapture
```
