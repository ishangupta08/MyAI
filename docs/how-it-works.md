# How MyAI works

The details behind the app: how it picks models, what the terminal commands do, and where things are in the code.
To install and use MyAI you only need the [README](../README.md).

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

## Loading several models

After loading a model, MyAI measures the memory it takes and plans with that from then on (`memory.json`). When there is no room
for another, Smart first closes models whose strengths the others cover, then the longest unused, and never one you marked
**Keep loaded**. Models that answer at the same moment share the hardware, so each is slower.

## Compact chat and past chats

**Compact chat** has the model turn the messages so far into short notes, kept as an .md file in `compact`. From then on it reads
the notes instead of the messages. Each question also brings back up to three matching pieces of the original messages and
documents, word for word. **Use past chats** does the same with your other chats. The approach (keep everything verbatim, search by
exchange, load only what is needed) comes from [MemPalace](https://github.com/MemPalace/mempalace). The search here goes by words,
not by meaning, and needs no extra model.

## Model files you add yourself

MyAI can use a GGUF file that is already on the computer. It reads the settings at the start of the file to work out the memory it needs,
and refuses files that are cut off, are not GGUF or cannot chat. `settings.json` remembers only where the file is. Removing it from the
list leaves the file alone. Such a model has no test scores. If its folder holds no other model, a `mmproj` file beside it is used for
reading images. Usage statistics say "own file" instead of its name.

## Images, video and speech

`data/create.json` lists the models for this, the preferred one last within each kind, with the address, size and checksum of every file. A model is made of
several files that work one after the other: one reads your words, one makes the picture, one turns it into pixels. The list is part of
the program, so a change needs a new build.

MyAI compares each model with this computer's memory:

- **Graphics card:** the largest file and its working memory fit on the card. The other files wait in RAM for their turn.
- **Graphics card and RAM:** the largest file doesn't fit on the card, but everything fits in both together. Slower.
- **Processor:** no usable graphics card. Images are slow, speech is fine, and video isn't offered.

It suggests the best model of the first kind, otherwise the smallest that runs at all. For this it assumes that Windows and a few
programs take about a third of the RAM. Before it starts, it looks at the memory that is really free. If the chat model is in the way, it
is unloaded and comes back with the next message.

The Models page also names the best chat model for each task, whether it fits or not (`leaders` in `src/fit.rs`). They are ranked by published scores. For coding, maths and images only models with a test of that skill count, and it is averaged with the general score if there is one. Image, video and speech models have no common test, so their order in `data/create.json` decides.

Images and videos are made by [stable-diffusion.cpp](https://github.com/leejet/stable-diffusion.cpp), one fixed release of it, because
its interface still changes. Speech is made by llama.cpp. For video, MyAI lets the engine skip rounds that would change little (`easycache`), which halved the time. Long texts are read in pieces of about 400 letters and joined. What was made is
kept in the folder `created` beside the chats, and the model is unloaded after five minutes without use. The log is `create.log`.

`make` in `settings.json` lists what is switched on. Without it there are no sections, no models are offered and nothing is made; the program refuses such requests too.

### The queue

Everything made in Image, Audio and Video is a task in `created/tasks.json`: what was asked, the model, the project, the chat it was
planned in, and later the file. One thread works through the list and ends when nothing is left. It waits while an answer is being written or a model
is downloading. After a restart the queue is paused, so that opening MyAI never starts hours of work by itself.

To turn a chat into tasks, the chat model lists what was planned as JSON, in a fixed form the engine enforces. The user checks that list before anything is added.

## Staying light

After 15 minutes without a message MyAI unloads the model, unless the user chose to keep it loaded. `rest` in `settings.json` sets the
minutes; 0 is never. The engine runs with low priority, so other programs come first. While the window is minimised, the page sleeps.

## Updates

At the start MyAI asks GitHub for the latest release. The installer's address must be in this project's releases, and the download must
match the checksum GitHub gives for it. The installer itself is not signed. To make an update available, publish a release with
`MyAI-Setup.exe` whose tag is a higher version, such as `v0.3.1`. If you publish your own version of MyAI, change the addresses at the
top of `src/update.rs`. For tests, `MYAI_UPDATE_TEST=http://127.0.0.1:9555` asks a stand-in on this computer.

## Usage statistics

`KEY` at the top of `src/usage.rs` is the PostHog project they go to, and `PLACE` its region. With an empty key MyAI never asks and never
sends. If you publish your own version of MyAI, use your own key or leave it empty. To see what goes out, set
`MYAI_USAGE_TEST=http://127.0.0.1:9444` and listen there; only addresses on this computer are accepted.

## Skills

Each skill is a folder in `skills` with a `SKILL.md`, the form Claude uses. Only the instructions are used: scripts and other files
in a skill are not run or read. `$ARGUMENTS` in the instructions stands for the rest of the message.

## Terminal commands

```
myai build                 # make the list of models (needs internet)
myai build --add           # only read the hand-picked models again, which takes seconds
myai recommend             # best model for this computer
myai app                   # choose a model and chat, in the browser
myai run qwen3.5-4b        # download one model and chat with it
myai scan                  # what this computer offers
myai explain qwen3.5-9b    # why a model is or isn't recommended
```

You can also plan for a computer you don't have in front of you:

```
myai recommend --gpu "RTX 4090" --vram 24 --ram 64
myai recommend --gpu "Apple M4 Max" --ram 64
myai recommend --no-gpu --ram 16 --ram-bandwidth 30
myai scan --save pc.json   # edit it, then: myai recommend --profile pc.json
```

If tablets are offered the wrong address, start with `myai app --address 192.168.1.20`, using this computer's own address.

## Running a model

`run` picks the best model, or takes a name: `myai run qwen3.5-4b --quant Q4_K_M`. It asks before
downloading, continues interrupted downloads, checks every file's checksum, and sets up llama.cpp by itself
on Windows, Linux and Apple Silicon. Everything is kept beside the catalogue: `models`, `engine`,
`speeds.json` (real speeds, used in later recommendations), `memory.json` (real memory use) and `engine.log`, with `engine-2.log` and so on for more models at once. The chat is only reachable
from this computer, at http://127.0.0.1:8642. Chats are stored in the browser.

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
| `package/` | The Windows installer (`build.ps1`) and the Mac app (`build-mac.sh`), with their icons |
| `src/main.rs` | The commands, and a reading order for the other files |
| `src/app.rs` | Answers the browser page: chat, downloads, settings |
| `src/app.html` | The browser page itself |
| `src/chats.rs` | Saves, lists and exports chats |
| `src/memory.rs` | Searches old chats |
| `src/home.rs` | Where the installed program keeps its data, and moving it |
| `src/create.rs` | Makes images, videos and speech |
| `src/tasks.rs` | The queue of things to make, and the list of finished ones |
| `data/create.json` | The models for that |
| `src/files.rs` | Gets the text out of PDF, Word, PowerPoint and Excel files |
| `src/settings.rs` | Remembers folders and other choices |
| `src/update.rs` | Looks for a newer MyAI and installs it |
| `src/usage.rs` | Sends usage statistics, if the user agreed |
| `src/tablet.rs` | Lets a tablet in with a code |
| `src/pair.html` | The page where a tablet enters the code |

Every file starts with a plain explanation of what it does. To follow the code, begin with `src/main.rs`; the formula is explained step by step in `src/fit.rs`.

`build` takes about 10 minutes the first time and 3 to 5 after that, because it reuses unchanged models. Set `HF_TOKEN` for higher rate limits.

GPU memory speeds and benchmark runs in `data/` come from [What Models?](https://whatmodelscanirun.com) (MIT), see `data/NOTICE.md`.
