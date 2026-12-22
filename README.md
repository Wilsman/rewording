# Rewording (native)

Highlight text anywhere on Windows and press **Ctrl+Shift+Space**:

- **In a text box** it's rewritten in place. A small pill then floats above the
  text with other versions (Proofread, Shorter, Friendlier, Professional,
  Longer, Simpler, Code, Original). Click one to swap it in. Every version is made
  from your original text.
- **Anywhere else** (web pages, PDFs, read-only views) a bubble explains it.
  The model picks what fits: a summary, an answer to a question, a definition
  of a term, an explanation of code or an error, or a translation. The reply
  streams in as it's written. Chips on a summary, explanation or
  translation write it again in another style: One line, Key points, Simple or
  To-dos. The Answer chip answers a question the model took for ordinary text.
  Answers come from the model's memory, so they're marked unverified, and
  Search opens the question in your browser (a Google search).
  The speaker button reads the highlighted text aloud, or its translation
  when it isn't in English. Press it again, or close the bubble, to stop.
  Drag the empty space along its top bar to move it.

Esc, a click elsewhere, typing or switching windows closes the pill. The bubble
stays open until you press its X or the shortcut again. Esc
while it's working drops the result.

It's built with [Rune](https://github.com/anomalyco/rune), a native GPU Rust UI
with no web view. It uses `rune-kit` and the OpenCode theme, styled after
[Hex](https://github.com/anomalyco/hex). It lives in the tray, and a click on
the icon opens Settings.

The first launch opens a short tour, like Hex's: welcome, setup (the model
download and the shortcut), a try-it step, and done. Settings has a
Playground page with sample text where the shortcut runs for real: a rewrite,
another version from the strip, and an explanation, each ticked off once it
works. In Rewording's own window the shortcut only works there.
`REWORDING_TOUR=1` shows the tour again without touching saved settings.

## Runs on your PC

Like Hex, the model runs on your own machine. On first launch Rewording
downloads **Gemma 4 E2B** (Apache 2.0, 3.1 GB, Q4_K_M GGUF) to
`%LOCALAPPDATA%\Rewording\models`, checks its SHA-256, and from then on works
offline with no key. Settings shows the download progress. An interrupted
download resumes where it stopped, and a connection that slows to a crawl is
dropped and resumed on a fresh one.

It runs in-process with [llama.cpp](https://github.com/ggml-org/llama.cpp)
(through `llama-cpp-2`) on the graphics card via Vulkan, so any recent GPU works.
On an RTX 4080 SUPER:

- a short rewrite takes 0.1 to 0.3 s;
- an explanation starts in about 80 ms and finishes in about 0.3 s;
- loading takes about 2 to 3 s at launch, including a short warm-up run.
  The very first launch on a machine also compiles the GPU shaders, which
  took up to 20 s here; the driver caches them after that. The warm-up is
  meant to move that cost off the first shortcut press, but that hasn't been
  checked against an empty shader cache.
- Settings › Free memory when unused (off by default, like Hex's Free memory
  when idle) frees the model after 5 min, 15 min or 1 hour without a request.
  That gave back about 1.2 GB of graphics memory here; reloading took about
  1.5 s and needed no shader warm-up. The test
  `cargo test --release -- --ignored frees` checks it with the real model.

Gemma 4 E2B was picked in a December 2026 bake-off as the smallest model that
always followed the format (no preamble, a `[[Kind]]` tag on every
explanation) and kept URLs and @mentions intact.

Read aloud uses **Phonon 31M** with the British voice Maeve (both Apache 2.0,
65 MB together), through Gradium's own Rust runtime, `ptts`. They download the
first time you press the button, into `phonon-31m-en` beside the model, and are
checked the same way. It speaks English only and runs on the processor, so the
graphics card stays free. Once loaded, the first sound came after 140 to 220 ms
on a Ryzen 7 5800X3D. The voice is freed after 5 min unused and takes about 1 s
to load again, which starts when the bubble opens. The voice itself sends
nothing online; with OpenRouter, the bubble's explanation still does.

OpenRouter is still there under Settings > Runs on, for bigger online models.
To answer a question, the model also gets the title of the window it was asked
in, as a hint at the game or product it's about. With OpenRouter that title
leaves your PC along with the question, except in email apps and sites and
when the title has an email address in it.

## Smarter and faster than the Tauri version

- **Reasoning off.** OpenRouter requests ask for no hidden reasoning, which is
  the biggest speed-up for online models: about 0.5 to 1 s per rewrite instead
  of 5 to 15 s. A model that can't skip reasoning gets the request again
  without the hint. The local model never reasons.
- **Warm connection.** With OpenRouter, one shared HTTPS connection is opened
  while your selection is copied. The copy polls the clipboard instead of
  waiting a fixed time (about 40 ms).
- **Knows where you're writing.** Chat apps keep messages short and casual,
  email keeps greetings and sign-offs, and code tools keep identifiers and
  backticks. URLs, @mentions, numbers and names are never touched. Markdown is
  used only where the app renders it.
- **Can learn how you write.** With Settings > Learn how I write (off by
  default), Rewrite and Longer keep your own words. When Rewrite swaps a word of
  yours for another ("tbh" for "to be honest") in two different messages, it's
  kept from then on, and British spelling is noticed the same way. Typos and
  names don't count. Only the words and how often they came up are saved, in
  `%LOCALAPPDATA%\Rewording\voice.json`, never your messages. Settings lists
  them; click one to stop keeping it.
- **Never pastes into the wrong window.** If you've moved to another window
  when the reply arrives, the result goes on your clipboard instead.

## Install

Download `rewording-setup-x64.exe` from the latest release and run it. It
installs for your user only (no admin prompt) into
`%LOCALAPPDATA%\Programs\Rewording`, adds a Start Menu shortcut and an Apps &
Features entry, and opens Rewording. Uninstalling asks whether to also delete
the settings and the downloaded model. `rewording-windows-x64.zip` is the same
app without the installer.

## Updates

Like Hex, Rewording updates itself. It checks this repo's latest release 10
seconds after launch and then every hour (or at once with Settings > Check for
updates). A newer version downloads in the background, and its size and
SHA-256 are checked against GitHub's before it's kept. Settings and the tray
menu then offer Restart to update; quitting installs it too, for next time.
Builds run from `target\` and debug builds don't check. A copy in a folder it
can't write to links to the download instead.

The new version installs itself: Rewording starts the downloaded exe as a
helper and exits, and the helper waits for it, copies itself over
`rewording.exe` (retrying while Windows still holds the old file), updates the
Apps & Features version and, for Restart to update, starts Rewording again.

## Run

```powershell
cargo run --release
```

Building needs CMake, the Vulkan SDK (`VULKAN_SDK` set) and libclang for
bindgen, for example
`$env:LIBCLANG_PATH = "C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Tools\Llvm\x64\bin"`.
The first build compiles llama.cpp and its Vulkan shaders, which takes a few
minutes. On this machine a fresh build sometimes fails at
`vulkan-shaders-gen-install.rule` (MSB8066); running `cargo build` again gets
past it. The cause isn't known yet.

Settings are saved in `%APPDATA%\Rewording\settings.json`. The first launch
reads the Tauri app's settings, and both share the API key in Windows
Credential Manager. Turning on Launch at login adds a `Rewording` entry under
`HKCU\...\Run`.

Developer tools:

```powershell
cargo test
# Render a view headless (scenes: pill working|ready|swapping|error,
# bubble reading|summary|explanation|answer|answer-tip|reply|error|
#   speaking|voice-downloading|voice-failed,
# settings default|downloading|missing|unloaded|failed|openrouter|update-ready|update-downloading)
target\debug\rewording.exe --preview pill -- --snap pill.png --scene ready --theme light
# Read aloud with the real voice: odd selections, and playing then stopping (out loud)
cargo test --release -- --ignored odd
cargo test --release -- --ignored plays
# Time the on-device model on fixture rewrites and explanations
target\release\rewording.exe --local-bench
# Time an OpenRouter rewrite and explanation with the saved key and model (or a named model)
target\release\rewording.exe --bench nvidia/nemotron-3.5-lightning:free
# Keep the model somewhere else (e.g. off a full system drive)
$env:REWORDING_MODEL_DIR = "F:\models"
# Run beside an installed copy with a different shortcut or model
$env:REWORDING_HOTKEY = "ctrl+shift+f9"; $env:REWORDING_ENGINE = "openrouter"; $env:REWORDING_MODEL = "openrouter/free"
```

Rune is pinned to the same revision Hex uses. Its six `[patch.crates-io]`
entries must move with it (see Rune's README, "Depending on Rune").

## Releasing

Bump `version` in `Cargo.toml`, commit, then:

```powershell
.\scripts\release.ps1 -Publish -NotesFile notes.md   # notes optional; keep the file outside the repo
```

That tags HEAD and pushes the tag. The Release workflow
(`.github/workflows/release.yml`) then builds on GitHub: it runs
`scripts/release.ps1`, which builds `dist\rewording-windows-x64.zip` (the
name and layout the updater expects) with its own cargo cache under
`target\dist`, runs the tests, and stops if the exe contains the build
machine's user name, profile path, PC name or git email. It then compiles
`installer\rewording.iss` with Inno Setup 6 into
`dist\rewording-setup-x64.exe` and checks that the same way. The workflow
uploads both to a draft release and then publishes it, so the updater never
sees a release without its zip. With `-NotesFile` the draft carries your notes;
without it GitHub writes them. To build a tag again, run the workflow from the
Actions tab with that tag.

To skip the wait for GitHub's build, use `.\scripts\release.ps1 -Local`
(with `-NotesFile` if you like). It does the same build and checks here,
pushes HEAD, uploads both files to a draft release and publishes it. That
creates the tag, and the Release workflow it starts sees the zip is already
there and stops. This is the fast way: the first local build compiles
llama.cpp into `target\dist`, and later ones reuse it.

To add a macOS build to a release (Apple Silicon), run this on a Mac at the
tagged commit, after the release exists (or as a draft):

```bash
./scripts/release-macos.sh            # build, test and package into dist/
./scripts/release-macos.sh --upload   # upload rewording-macos-arm64.zip to the release
```

The Windows release stays the main release; the macOS zip is just another
asset on it. `--upload` checks that HEAD is exactly the tag's commit and
replaces an existing macOS asset if you rerun it.

The Release workflow does this by itself when a release has no macOS zip yet:
after the Windows job it builds on `macos-latest` (Apple Silicon) and adds
`rewording-macos-arm64.zip` to the release Windows made. It never publishes a
release of its own, so a Mac-only release can't become the latest one the
Windows updater sees. To add the macOS build to a release that already went
out, run the workflow from the Actions tab with that tag.

The macOS build is ad-hoc signed, not notarized. Another Mac may need a
right-click → Open the first time, or `xattr -d com.apple.quarantine rewording`.

To keep it fast, leave `LIBCLANG_PATH` exactly as it was for the last build.
Any change, even `\` to `/`, compiles llama.cpp again (3 to 5 min). The value the
cache was built with is in
`target\dist\release\.fingerprint\bindgen-*\run-build-script-*.json`. Deleting
`target\dist` also starts over, and new dependencies compile once.

`.\scripts\release.ps1` without `-Publish` does the same build and checks
locally. It needs [Inno Setup 6](https://jrsoftware.org/isdl.php), or
`$env:ISCC` pointing at `ISCC.exe`.

To try an update end to end, serve a copy of the release JSON (`tag_name`,
and an asset with `name`, `size`, `digest` and `browser_download_url`) and
point a copy outside `target\` at it with `REWORDING_UPDATE_URL`.
