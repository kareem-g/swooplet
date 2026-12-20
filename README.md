<p align="center">
  <img src="app/desktop/icons/icon.png" width="128" alt="Swooplet icon">
</p>
<h1 align="center">Swooplet</h1>
<p align="center">
  Tell your computer what to do. Type it or say it, and Swooplet does it.<br>
  One small AI model that sees, hears, clicks, types, scrolls, writes and draws. It runs on your own computer, without internet.
</p>

<p align="center">
  <a href="docs/motion.mp4"><img src="docs/motion.gif" width="600" alt="Animated film: say it, and the calculator opens before the sentence is finished. Change your mind, and Chess makes way for Notes. 2.2B parameters, 1.4 GB, 0.15 seconds, zero cost"></a><br>
  <b><a href="docs/motion.mp4">Watch the film</a></b> (31 seconds, with sound). It is an animation. The real thing is below.
</p>

<p align="center">
  <a href="docs/demo.mp4"><img src="docs/demo.gif" width="420" alt="Swooplet opens the calculator after a change of mind, moves its window while the person still talks, draws an arrow at the equals key, and does four steps from one sentence"></a><br>
  <b><a href="docs/demo.mp4">Watch the real demo</a></b> (75 seconds, with sound)
</p>

The demo was filmed in one take and at real speed on a Mac mini M1 with 8 GB. The commands are spoken by a computer voice and played straight into Swooplet.

> **Status: early test version.** The model is finished and [free to download](https://huggingface.co/kareemgameel/Swooplet-Omni-2B). The app runs on Mac and Linux for testing, Windows comes next. See [Where it runs](#where-it-runs) and [What works today](#what-works-today).

## Where it runs

| | Mac | Linux | Windows |
|---|---|---|---|
| **The app** | in testing | in testing | not yet: it can't see or control anything there |
| **The model by itself** | yes | yes | yes |
| Download | [**Swooplet-Mac.dmg**](https://github.com/kareem-g/swooplet/releases/latest/download/Swooplet-Mac.dmg) (39 MB app; model downloads on first start) | [**Swooplet_0.2.4_amd64.deb**](https://github.com/kareem-g/swooplet/releases/latest/download/Swooplet_0.2.4_amd64.deb) (62 MB app; model downloads on first start) | [the model](https://huggingface.co/kareemgameel/Swooplet-Omni-2B#how-to-use-it) |
| How to install | [on a Mac](#install-on-a-mac) | [on Linux](#install-on-linux) | |
| Tested on | M1 with 8 GB | Ubuntu 22.04, X11 | Windows Server 2025 (the model) |
| Open the popup | Option+Space | Ctrl+Alt+Space | |

On Windows you can already use the model in your own programs. [Three steps on the model page](https://huggingface.co/kareemgameel/Swooplet-Omni-2B#how-to-use-it), the same for every system.

### Known limitations

- **Linux, Wayland: support is coming soon.** There Swooplet still talks, listens, opens programs and remembers, but it cannot yet see the screen or use the mouse and keyboard — and until that support ships it says so plainly instead of half-working. For full control today, log in with an **X11 session**: at the login screen, open the session menu (usually a gear icon) and pick the X11 or Xorg session. Settings → System & permission check shows the state of everything, live.
- Mac: spoken commands were tested with computer voices only, not yet with real people.

## What you can say

| You want to | Say or type |
|---|---|
| Open and switch apps | `open the calculator` · `switch to Firefox` |
| Press things | `press the seven button` · `turn on the line numbers` |
| Type exact words | `type Meeting at 10:30 with Lena` |
| Have something written | `make me a grocery list with milk, eggs and bread` · `write an email to Sam that I will be late` |
| Move around | `scroll down` · `go to the top` · `put this window on the left` |
| Use the keyboard | `select everything` · `undo that` · `press ctrl+5` (shortcuts such as copy and save fit your system) |
| Find something by looking | `click the green circle` |
| Work something out | `509 * 100` · `what is 12.5 percent of 840` (exact) |
| Ask about the screen | `what is this window about?` |
| Chat naturally (text on screen + voice) | `can you hear me?` · `An you hear me` · `what can you do?` |
| Analyze a pasted picture | copy an image, paste it in the popup with Ctrl+V / Cmd+V |
| Look something up or open a site | `look up the Eiffel Tower` · `who is the current CEO of OpenAI?` · `open the 2048 game` |
| Be shown something | `where is the save button` |
| Draw on the screen | `draw a red arrow at the save button` · `write Look here on the screen` |
| Do many things in a row | `open the calculator, then press 7, then press times, then press 8, then press equals` |

## Keys and buttons

| To do this | Mac | Linux |
|---|---|---|
| Open or close the popup | tap **Option+Space** | tap **Ctrl+Alt+Space** |
| Talk while you hold the keys | hold **Option+Space**, talk, let go | hold **Ctrl+Alt+Space**, talk, let go |
| Send what you typed | **Enter** | **Enter** |
| Stop it while it works | **Escape**, the stop button, or say "stop" | the same |
| Answer "Delete?" and other questions | click **Yes** or **No**, or say it. **Escape** means no | the same |
| Open the settings | **Cmd+comma**, or click the Swooplet mark on the left | **Ctrl+comma**, or click the mark |

You don't have to press anything while you talk. Open the popup, speak, and stop talking: after about a second of silence it knows you are done. If it doesn't listen by itself, click the round sound button on the right, or switch on **Listen as soon as it opens** in the settings. You can change the shortcut there too.

## How it feels

- **A small glass popup** at the bottom of the screen. Press **Option+Space** on a Mac or **Ctrl+Alt+Space** on Linux, then talk or type.
- **It listens while you speak.** Your words appear live, and the next words are guessed in grey. When you finish, the whole request goes to Swooplet-Omni, which can do several steps in a row.
- **Change your mind.** A new request while something is running stops the old task and starts the new one. Escape or the stop button stops everything; Swooplet hushes when you talk over an answer.
- **A panel above the popup** answers questions, with a small picture of what it looked at. Ask a follow-up and it remembers the last answer. For long tasks, the panel ticks off each step.
- **It asks first** before it deletes, sends, buys or publishes something. Answer with the buttons or just say "yes" or "no".
- **It can work in the background** (switch it on in the settings). You keep your mouse, your keyboard and the window you are in, and Swooplet works beside you in another one.
- **Sounds** tell you when it listens, is done, needs an answer or is sorry.

## Install on a Mac

For Macs with an Apple chip (M1 or newer). The app and the engine are in one file; Swooplet downloads the Swooplet-Omni-2B model from Hugging Face on first start (so model downloads count on Hugging Face).

1. Download [Swooplet-Mac.dmg](https://github.com/kareem-g/swooplet/releases/latest/download/Swooplet-Mac.dmg), open it, and drag Swooplet into Applications.
2. Open Swooplet. macOS stops it the first time, because the app is not registered with Apple. If you trust it, go to **System Settings, Privacy & Security** and choose **Open Anyway**.
3. Press **Allow** next to **Accessibility** (to click and type) and **Screen Recording** (to look at the screen).

After an update, macOS asks for these again. Remove the old Swooplet from both lists first.

| Needs | |
|---|---|
| Mac | M1 or newer, macOS 13.3 or newer. Tested on an M1 with 8 GB |
| Memory | about 2 GB free |
| Disk | about 1.5 GB |

## Install on Linux

For Debian, Ubuntu, Mint and similar systems, 64-bit. You need the app from the [newest release](https://github.com/kareem-g/swooplet/releases/latest):

1. the app: `Swooplet_…_amd64.deb`

```bash
sudo apt install ./Swooplet_*_amd64.deb
```

Then start **Swooplet** from your apps. On first start it pulls one quantization of the Swooplet-Omni-2B model from Hugging Face into its own data folder (Q4_K_M by default, about 1.4 GB, counted on Hugging Face); progress is shown in Settings. If a complete 8-bit (Q8_0) pair is already installed, Swooplet keeps using it and does not download the 4-bit copy, so it never keeps both quantizations. Starting it a second time also opens the popup, so you can bind it to any key.

| Needs | |
|---|---|
| Memory | about 3 GB free |
| Disk | about 1.5 GB |
| Graphics chip | not needed, but much faster with one (Vulkan) |
| Desktop | tested on X11. [Wayland support is coming soon](#known-limitations) — use an X11 session today |

## Choose your model

Click the Swooplet mark on the left of the popup to open the settings. There you can point Swooplet to any model file, or use another provider instead:

OpenAI · Anthropic · Google Gemini · OpenRouter · Ollama · LM Studio · vLLM · anything that speaks the OpenAI format

Keys are kept in the safe place of your system (keychain), never in a file.

**What leaves your computer:** with Swooplet's own model, nothing, unless you switch on [web search](#web-search). With another provider, your words, the names of things on the screen and, when needed, a picture of the screen are sent to that provider. The sound of your voice never is.

## Web search

On by default; switch it off in the settings. Swooplet answers questions about the world from the web, shows the pages it used, and its model can choose a web search or open a URL when a request needs it (for example "open the 2048 game"). Click a source to open it.

- **Without a key** it searches Wikipedia (in English).
- **With your own [Brave Search](https://brave.com/search/api/) key** it searches the whole web. Not tested with a real key yet.
- Only the words of your question are sent: no picture, no sound, nothing from your screen.
- Questions about your screen are never searched. Without internet, the model answers as well as it can by itself.
- What a page says is only used for the answer. It can never make Swooplet click or type.

## Work in the background

| System | How |
|---|---|
| Linux, X11 | Swooplet gets its own second mouse pointer and keyboard |
| Mac | clicks and keys are sent straight to the app. Not tested yet |
| Linux, Wayland | only what apps allow without a mouse, because Wayland has just one. Seeing the screen and the mouse wait for [Wayland support](#known-limitations) |

Good to know: it shares your clipboard, and it never clicks where your own window is in front. Then it tells you instead.

## What works today

Scores of the final model, [Swooplet-Omni-2B](https://huggingface.co/kareemgameel/Swooplet-Omni-2B), on tests it never saw in training. The small version is the one that runs on laptops:

| Test | Full model | Small version, Apple M1 |
|---|---|---|
| Typed commands | 431 of 457 (94%) | 435 of 457 (95%), 0.15 s each |
| Spoken commands | 393 of 434 (91%) | 388 of 434 (89%), 0.24 s each |
| Finding easy things by looking (ScreenSpot v2, desktop) | 280 of 334 (84%) | not tested |
| Finding hard things by looking (GroundCUA) | 148 of 200 (74%) | 73 of 100, about 3 s each |

The times count from when it has read the buttons of the app. Most clicks don't need looking at all: Swooplet reads the buttons and fields from the app itself and picks from that list, which is faster and surer.

The app itself:

- **Mac** (M1, 8 GB, final model): 15 of 15 typed tasks right on a real desktop, with real clicks and typing. Spoken commands were tried with computer voices only, not yet with real people.
- **Linux** (Ubuntu 22.04, X11, no graphics chip, final model): 40 of 42 tasks right: 28 of 29 everyday commands, 7 of 7 long tasks, 2 of 3 with web search and 3 of 3 in the background. Half of the everyday commands took 0.1 seconds or less. A long task took about 4 seconds, and finding something by looking about 15.
  - What went wrong: it could not find the menu entry for "turn on the line numbers" and said so, and right after a question about a book it answered "what does this text say?" with that book.
- **Windows:** the app can't control anything there yet. The model gave the right answer to all 6 example commands.

## How it works

Swooplet runs a local live-control runtime in the spirit of [OpenSkydive](https://openskydive.ai): a streaming voice lane, an optional asynchronous planner, a closed-loop motor and one coordinator that can stop or fence anything stale. **Swooplet-Omni is the only controller that decides every click, key and app action; risky actions are confirmed by the person.** See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the full design.

```
 you speak ──► Earlybird-29M ──► live words (full-duplex, echo-cancelled)
     │                              │
     └────────► Swooplet model ◄────┘◄── list of buttons, fields, menus and apps on the screen
       optional planner guidance      ◄── frame feedback where available + a picture only when needed
                      │
                      ▼
        click · type · keys · scroll · drag · window · write · answer · draw
                      │
                      ▼ (every action)
        root coordinator: generation fence · motor lease · guard · trace · human takeover
```

1. While the popup is open, the app reads what is on the screen and the model reads along, so the answer comes quickly.
2. There is no word, phrase or language table router in front of the model. Swooplet-Omni analyses the screen in plain language; a focused decision schema decides whether an interruption needs the person, or selects a generic harness capability (open site, search page, answer, computer action) when needed. Vision action screenshots carry a model-only coordinate grid, never shown on screen.
3. The native action model answers in short lines like `click 012`, `type hello` or `window left`, and every action is checked against fresh screen perception before the next step.
4. Requests can take several steps. If a page interruption (consent, age check, cookie notice, permission, verification, choice) appears, Swooplet stops before acting, explains it with the visible choices, waits for the person, learns the boundary as data, and resumes the remaining task after the answer. All platforms share the grid and harness loop.

## Folders

| Folder | What is in it |
|---|---|
| `app/brain` | what to do with words and answers, model and providers, web search, live speech (Rust, no system parts) |
| `app/desktop` | the popup, settings, sounds, microphone, Mac control (Tauri) |
| `app/linux` | reading and controlling Linux desktops, and the tests on a real desktop |
| `train` | data, training and scoring on Kaggle |

Everything in the app is Rust. To build it:

```bash
cd app/desktop && npx @tauri-apps/cli@2 build   # Linux
cd app && ./desktop/mac_app.sh                   # Mac
```

This needs the engine ([llama.cpp](https://github.com/ggml-org/llama.cpp)) in `app/desktop/engine` and the speech files in `app/desktop/voice`. The steps in [`.github/workflows/app.yml`](.github/workflows/app.yml) show how to get both.

## Thanks to

- [LFM3-Omni-2B](https://huggingface.co/LiquidAI/LFM3-Omni-2B) by Liquid AI, the model Swooplet is trained from (LFM Open License v1.0)
- [Earlybird-29M](https://huggingface.co/sahilmahendrakar/Earlybird-29M) for live words, made from Moonshine by Useful Sensors (MIT)
- [llama.cpp](https://github.com/ggml-org/llama.cpp) (MIT) and [Tauri](https://tauri.app) (MIT, Apache 2.0)
- [Kokoro-82M](https://huggingface.co/hexgrad/Kokoro-82M) (Apache 2.0), the voice in the video
- Freefall and MiniSkydive, whose agent-cursor and guide-highlight design inspired Swooplet's glass cursor and pointing marks (see [docs/NOTICES.md](docs/NOTICES.md))
- The training data: GroundCUA, Screen2AX-Task, AgentNet, LibriTTS-R and VCTK, and Piper for made-up voices

## Licence

Copyright 2026 kareem-g. Swooplet's code is free for personal and other noncommercial use, under the [PolyForm Noncommercial License 1.0.0](LICENSE.md). **Commercial use is not allowed** without permission.

The model has its own licence, the [LFM Open License v1.0](https://huggingface.co/kareemgameel/Swooplet-Omni-2B/blob/main/LICENSE) by Liquid AI. The other parts named above keep theirs.
