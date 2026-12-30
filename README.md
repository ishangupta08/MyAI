# MyAI

Finds the best AI chat model a computer can run, and lists the rest fastest first.

## Install it on Windows

Make the installer as described below, run `dist/MyAI-Setup.exe` and start **MyAI** from the Start menu. It has its own window; closing it also closes the models.
It installs for the current user and needs no administrator. Windows may warn about an unknown publisher, because the
installer is not signed: choose **More info**, then **Run anyway**.

Chats, settings, skills, the engine and (unless you choose another folder) models are in `%LOCALAPPDATA%\MyAI`, so installing a newer
version keeps them. Uninstall it under Windows Settings > Apps; it asks whether to delete that folder too. For models you
already have elsewhere, choose their folder under Settings > Models folder.

To make the installer you need Rust, the Visual Studio build tools and [Inno Setup 6](https://jrsoftware.org/isinfo.php). First run
`cargo run --release -- build`, which writes the list of models to `catalogue.json` (about 10 minutes), then
`powershell -ExecutionPolicy Bypass -File package/build.ps1`. The window and installer are for Windows; on a Mac or Linux, build it and use `myai app`.

## Use it from a terminal

```
cargo build --release
target/release/myai build        # make the model catalogue (needs internet)
target/release/myai recommend    # best model for this computer
target/release/myai app          # choose a model and chat, in the browser
target/release/myai run          # the same for one model, from the terminal
target/release/myai scan         # what this computer offers
target/release/myai explain qwen3.5-9b
```

For another computer, describe it:

```
myai recommend --gpu "RTX 4090" --vram 24 --ram 64
myai recommend --gpu "Apple M4 Max" --ram 64
myai recommend --no-gpu --ram 16 --ram-bandwidth 30
myai scan --save pc.json         # edit it, then: recommend --profile pc.json
```

## The app

`app` (or `table`) opens http://127.0.0.1:8640 with two sections. **Models** lists what runs here, with filters
for task, speed, test scores and abliterated models. **Chat** talks to the chosen model. Before downloading, the
page shows each file, its size and its source. The current model keeps working until the new one is ready to load.
The page answers only to this computer, and refuses requests from other websites. The current chat and the
theme are kept in the browser. The line above the message box shows the active model and can stop it. The model menu in the message box switches between downloaded models. **Smart** guesses the
task from words in the message (or an attached image) and uses the best suited downloaded model; it keeps the
loaded one unless another is clearly better, because loading takes time.

Several models can be loaded at once if they fit. **Keep loaded** in the model menu holds a model in memory next to
the others; the box is off, with the reason, when there is no room. Smart also leaves models loaded while there is
room. When there isn't, it first closes those whose strengths the others cover, then the longest unused, and never
one you keep. **Load a set that works together** suggests downloaded models that are good at different things and fit
together. After loading a model the app measures the memory it takes and plans with that from then on (`memory.json`).
Models answering at the same moment share the hardware, so each is slower.

Every chat goes into **History**, a panel on the left that minimizes to an icon, and **New chat** starts another. The microphone turns speech into text you can edit before sending. It runs on this computer with Qwen3-ASR-0.6B
(Apache 2.0, 1.0 GB, offered the first time), on the processor, and frees its memory after each use.

**Use on a tablet** (in Settings, off by default) lets an iPad or Android tablet on the same Wi-Fi use MyAI while it runs on
this computer. The tablet opens the address shown there and gives a 6-digit code once; ten wrong codes close pairing.
Folders and the tablet switch itself can only be changed on the computer. The connection is not encrypted, so use it on
networks you trust. Browsers do not allow a page like this to use a tablet's microphone; its keyboard's dictation works.
If the wrong address is offered, start with `myai app --address 192.168.1.20`. iPads need iPadOS 17.5 or later.

**Settings** (top right) has the theme, both folders and **Export chat**, which writes a copy to a folder of
its own: `chat.md`, the images you sent, the text of your documents and each piece of code as a file. Both are kept in the chats
folder (`chats` beside the catalogue until you change it). Downloaded models can be deleted under Models.
The first download asks where to keep models; later ones suggest the same place, and it can be changed each time.
Models in earlier folders are still found. These choices are in `settings.json`.

**Compact chat** has the model turn the messages so far into short notes. From then on it gets the notes instead of
the messages, which leaves room in its memory and makes answers start sooner. The notes are kept as an .md file in
`compact`; the messages stay in the chat and the history. This also happens by itself when a message would not fit.

After compacting, each question also brings back up to three matching pieces of the messages and documents that were
compacted, word for word. **Use past chats** (in Settings) does the same with all chats in the history. The approach (keep everything
verbatim, search by exchange, load only what is needed) comes from [MemPalace](https://github.com/MemPalace/mempalace);
the search here goes by words, not by meaning, and needs no extra model.

**Skills** are ready-made instructions for one kind of job. Type `/` in the message box (or press **/ Skills**), pick one and
write the rest of the message after it. Four are included; add your own there or under Settings. Each is a folder in `skills`
with a `SKILL.md`, the form Claude uses, so a `.md`, `.zip` or `.skill` file made for Claude can be added too. Only the
instructions are used: scripts and other files in a skill are not run or read. `$ARGUMENTS` in the instructions stands for the
rest of the message. A skill takes up the model's memory only in chats that use it.

**Keep skills on** (next to **/ Skills**) switches skills on for a whole chat; the model then follows them in every message
where they fit. A **project**, chosen in the history panel, is a group of chats with its own skills, which are on in each of them.
A chat can be moved under Settings. Deleting a project keeps its chats. Skills that are on are part of every request, but the
engine normally reads them only once per chat.

**While you wait** the page says what is going on: how long loading takes compared with last time, how many tokens the model
is reading, the latest lines of its thoughts, and how much it has written. The token count above the message box is what the
model has to remember now; press it for everything this chat has used. The engine counts these; a "~" marks an estimate.

**+** in the message box adds files; they can also be dropped on the page or pasted. PDF, Word, PowerPoint, Excel,
text and code files are read on this computer and their text is given to the model. If one is too long for the
model's memory, its first part is used and its thumbnail says how much. Images need a model that can read them.
The first time it offers their extra file and reloads the model with it; after that it is loaded whenever it
fits without slowing the model down. Images are made smaller (1024 pixels).

## Running a model

`run` picks the best model, or takes a name: `myai run qwen3.5-4b --quant Q4_K_M`. It asks before
downloading, continues interrupted downloads, checks every file's checksum, and sets up llama.cpp by itself
on Windows, Linux and Apple Silicon. Everything is kept beside the catalogue: `models`, `engine`,
`speeds.json` (real speeds, used in later recommendations), `memory.json` (real memory use) and `engine.log`, with `engine-2.log` and so on for more models at once. The chat is only reachable
from this computer, at http://127.0.0.1:8642. Chats are stored in the browser.

## How it decides

- **Size** comes from the real files on Hugging Face, never from a model's name.
- **Memory** is weights + conversation memory + vision part + 0.6 GB. It may use 90% of what is free now.
- **Speed** is the time to read the needed bytes from memory, plus a fixed time per layer. The numbers are fitted
  per GPU maker to 78 published llama.cpp runs (typical error about 9%), and shown as a range. AMD rests mostly on
  one card family, and Intel cards have no data yet, so their estimates are careful.
- **Conversation memory** follows the engine: layers with a short window, shared, compressed or looped memory are
  counted as such.
  Two models have been measured so far, on one GTX 1660 Ti laptop; see the tests in `src/fit.rs`.
- **Version** is one that stays on the GPU if possible, then the least compressed, from 4 to 8 bits.
- **Best** needs two published test results, unless no model that runs here has them. It is the fastest model within 3 points of the top benchmark level, among those that reach 8 tokens/s. Speeds within 10% count as equal, and then the higher score wins. Publishers report their own
  scores, so levels far above what models of that size usually reach are cut back.
- **The wish comes first**: choose one or more tasks in **Models** (or `recommend --task coding`) and two
  options follow: the most accurate, and a faster one (twice the speed counts as much as 10 points).
  The second loses at most 25 points if any model manages that; if nothing decent is faster, it is the next best. Tasks without published tests (such as medical or writing) go by general level plus the publisher's claim.
- **Teams**: two or three smaller models are suggested instead if they fit in memory together and beat the best single
  model on the chosen tasks: 5 points more on average with nothing 10 or more worse, or as good and 1.5 times as fast.
  None may run below 20 tokens/s unless it nearly matches the single model. Each must earn its place with evidence. A
  tested skill nobody measured for a model is estimated with care from its general level and shown as "about".
- **Basic model**: a small all-rounder (up to 3.5 GB) comes along if it fits without slowing the others much. With Smart
  on and several models loaded, it splits a request that needs different skills; each part goes to the best loaded
  model, which also sees what the earlier parts wrote.
- A copy inherits its original's scores only if its lineage, size and name all match.
  Its name may add only packaging words such as "GGUF" or a known compression method; any other extra word
  means no score.
- **Based on** and **Released** come from Hugging Face. A copy shows those of its original. **Updated** is the last change to the
  page you would download from.
- Abliterated models are listed and labelled. They never inherit the original's scores.

## Code

| File | Job |
| --- | --- |
| `src/hw.rs` | Reads the hardware and tests RAM speed |
| `src/gguf.rs` | Reads model facts from a file's first bytes |
| `src/catalogue.rs` | Builds `catalogue.json` from Hugging Face |
| `src/http.rs` | Web requests and downloads |
| `src/run.rs` | Starts the engine and chat, records real speed |
| `src/fit.rs` | Fit, speed, version choice, ranking, best pick |
| `src/team.rs` | Two options for the chosen tasks: one model or a team, and the basic model |
| `src/projects.rs` | Projects: groups of chats and their skills |
| `src/skills.rs` | Skills: reading, saving and adding them |
| `src/together.rs` | Which models can be loaded at once, and which go well together |
| `src/window.rs` | The program with its own window |
| `src/lib.rs` | The parts both programs share |
| `package/` | The installer: script, icon and `build.ps1` |
| `src/main.rs` | The commands, and a reading order for the other files |
| `src/app.rs` | Answers the browser page: chat, downloads, settings |
| `src/app.html` | The browser page itself |
| `src/chats.rs` | Saves, lists and exports chats |
| `src/memory.rs` | Searches old chats |
| `src/files.rs` | Gets the text out of PDF, Word, PowerPoint and Excel files |
| `src/settings.rs` | Remembers folders and other choices |
| `src/tablet.rs` | Lets a tablet in with a code |
| `src/pair.html` | The page where a tablet enters the code |

Every file starts with a plain explanation of what it does. To follow the code, begin with `src/main.rs`; the formula is explained step by step in `src/fit.rs`.

`build` takes about 10 minutes the first time and 3 to 5 after that, because it reuses unchanged models. Set `HF_TOKEN` for higher rate limits.

GPU memory speeds and benchmark runs in `data/` come from [What Models?](https://whatmodelscanirun.com) (MIT), see `data/NOTICE.md`.
