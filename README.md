# MyAI: run AI models on your own PC

MyAI is a free, open-source Windows app for chatting with AI on your own computer. It's a private alternative to online chatbots like ChatGPT: no account, no subscription, and it works offline once you've downloaded a model.

Not sure which AI model your PC can handle? MyAI checks your graphics card and memory, recommends two models that will run well, and downloads the one you pick.

### [⬇ Download MyAI for Windows](https://github.com/ishangupta08/MyAI/releases/latest/download/MyAI-Setup.exe)

Free, 8.7 MB, for 64-bit Windows 10 and 11. On a Mac or Linux, [build it yourself](#build-it-yourself).

![MyAI, a local AI chat app for Windows, answering a question](docs/chat.png)

## Get started

1. **Download and open `MyAI-Setup.exe`.** It doesn't need an administrator.
2. **Windows may warn you about an unknown publisher.** That's because the installer isn't signed; a certificate costs money. To carry on, choose **More info**, then **Run anyway**.
3. **Start MyAI** from the Start menu and open **Models**.
4. **Say what you want to do**, such as coding, writing or images. MyAI recommends two models: the most accurate one and a faster one.
5. **Press Select.** MyAI shows the size of the download and asks where to keep your models. Most are a few GB, so the first one takes a while.
6. **Write your first message.**

You need the internet to download a model. After that you can chat offline.

![MyAI recommending two AI models that fit this computer](docs/models.png)

## Will it run on my computer?

Open MyAI and look: it lists only the models that fit your computer. A graphics card with its own memory (a GPU) makes answers much faster. Without one, smaller models run on the processor.

Speed is shown in tokens per second. A token is a piece of a word, and eight tokens make about six words. The **Models** page shows what each model is fast enough for on your computer, and you can filter the list by it:

| What you're doing | Just usable | Comfortable |
| --- | --- | --- |
| Jobs that run overnight | 1 | 1 |
| Everyday chat | 5 | 10 |
| Long texts and summaries | 10 | 25 |
| Coding together with the AI | 20 | 50 |
| AI agents that work through many steps | 40 | 70 |

These are rules of thumb, based on [this comparison](https://openclawdc.com/blog/usable-tokens-per-second-by-task/). MyAI doesn't recommend models it expects to run below 8 tokens per second.

If a downloaded model doesn't fit in the memory that is free, the chat says roughly how much is missing. Close some programs and it unlocks by itself.

MyAI has been tested on one laptop so far, with an NVIDIA GTX 1660 Ti and 16 GB of memory. AMD and Intel graphics cards should work but haven't been tested. If something goes wrong on yours, please [open an issue](https://github.com/ishangupta08/MyAI/issues).

## What you can do

| To… | Do this |
| --- | --- |
| Ask about a file | Press **+**, or drop the file on the window. PDF, Word, PowerPoint, Excel, text and code files work |
| Ask about a picture | Add it the same way, with a model that can read images |
| Speak instead of typing | Press the microphone. The first time, it offers a 1 GB download |
| Get a more careful answer | Tick **Deep thinking**. It takes longer |
| Use a different model | Open the menu under the message box. **Smart** picks one of your downloaded models for each message |
| Reuse instructions | Type **/** and choose a skill. Four are included, and you can write your own or add ones made for Claude |
| Find an old chat | Open **History** on the left. Every chat is saved automatically |
| Group related chats | Make a **project** in the history panel. Its skills are on in all its chats |
| Continue a very long chat | Press **Compact chat**. The model works from short notes, and your messages stay in the chat |
| Save a readable copy | **Settings > Export chat** |
| Chat from an iPad or Android tablet | **Settings > Use on a tablet**, on the same Wi-Fi |
| Remove a model | Open **Models**, find it under **On this computer** and press **Delete** |

Settings also has a dark theme and lets you change where chats and models are kept.

## Is it private?

Yes. Your messages, files and voice stay on your computer. MyAI goes online to download models from Hugging Face and the program that runs them from GitHub. When it starts, it also asks GitHub whether there is a newer version of MyAI; you can switch that off in Settings. Nothing you write is sent with those requests.

**Usage statistics are off unless you say yes.** From version 0.2.0, MyAI asks once whether it may send small reports about how it runs. They show us which computers it runs well on and what needs fixing.

- **Sent if you agree:** MyAI and Windows version, graphics card, memory size, which models you start, whether they worked and how fast they are, which features you use, and whether the engine quit unexpectedly.
- **Never sent:** your chats, files, folder names, skills, projects or the text of error messages.

They go to [PostHog](https://posthog.com), a statistics service, under a random number that is deleted from your computer when you switch sharing off. As with any website, PostHog's servers see your internet address when they receive something; MyAI asks them not to look up your location. **Settings > Share usage statistics** has the switch and shows exactly what was sent. The code is in [src/usage.rs](src/usage.rs).

Tablet access is off until you turn it on. That connection isn't encrypted, so use it only on Wi-Fi you trust.

AI models can be wrong and still sound sure. Check anything important.

## Common questions

**Is it really free?** Yes. MyAI and the models it lists cost nothing to download or use. Some models have rules about how you may use them, and MyAI shows you the licence before the download.

**Which models can I use?** Open models from Hugging Face in the GGUF format, from families such as Qwen, Gemma and Granite. The list depends on your computer.

**Where are my files?** Chats, settings and skills are in `%LOCALAPPDATA%\MyAI`. Models are in the folder you chose with the first download.

**I already have models downloaded by MyAI.** Choose their folder under **Settings > Models folder**.

**How do I update?** MyAI tells you when it starts if there is a newer version. Press **Update now**: it downloads the update, installs it and opens again in the same chat. Your chats, settings and models stay.

Versions 0.1.0 and 0.2.0 can't do this yet. If you have one of them, close MyAI, then download and run the new installer once.

**Does it slow down my computer?** Hardly, while it waits. A loaded model takes several GB of memory, so MyAI unloads it after 15 minutes without a message and loads it again when you write. You can switch that off with **Settings > Free memory when idle**. While a model answers it works hard, but your other programs go first.

**How do I uninstall?** Open Windows **Settings > Apps**, find MyAI and choose Uninstall. It asks whether to delete your chats and models too, and keeps them unless you say yes.

**The window says it needs WebView2.** Most Windows computers already have it. If yours doesn't, get it from [Microsoft](https://go.microsoft.com/fwlink/p/?LinkId=2124703) and start MyAI again.

**The model is slow.** Choose the recommendation marked **Faster**, and close games or other programs that use the graphics card.

**What does "abliterated" mean?** Someone changed the model so that it refuses fewer requests. These models are labelled, and you can hide them.

## Build it yourself

You need [Rust](https://rustup.rs). On Windows, also install the Visual Studio Build Tools with the C++ workload.

```
git clone https://github.com/ishangupta08/MyAI.git
cd MyAI
cargo build --release
cargo run --release -- build
cargo run --release -- app
```

The fourth line makes the list of models from Hugging Face, which takes about 10 minutes the first time. The last one opens MyAI in your browser. MyAI is written to run on Linux and Apple Silicon Macs too, but hasn't been tested on them.

To make the Windows installer, install [Inno Setup 6](https://jrsoftware.org/isinfo.php) as well and run:

```
powershell -ExecutionPolicy Bypass -File package/build.ps1
```

[How MyAI works](docs/how-it-works.md) explains how models are chosen, the terminal commands and the code.

## Thanks

[llama.cpp](https://github.com/ggml-org/llama.cpp) runs the models, and they come from [Hugging Face](https://huggingface.co). The graphics card speeds and benchmarks are from [What Models?](https://whatmodelscanirun.com), under the MIT licence in [data/NOTICE.md](data/NOTICE.md). Searching old chats follows an idea from [MemPalace](https://github.com/MemPalace/mempalace).

## Licence

MyAI is under the [MIT licence](LICENSE): you may use, change and share it, as long as you keep the licence notice. The AI models have licences of their own, which MyAI shows before you download one.

## Changelog

<details>
<summary><b>What changed in each version</b></summary>

### 0.3.0 (31 December 2026)

- **Updates:** MyAI tells you about a new version when it starts and can install it for you. You come back to the same chat, and a message you haven't sent yet is still there.
- **Lighter:** it uses much less of the processor, and nearly none while minimised. A model you haven't used for 15 minutes is unloaded to free memory, and loads again when you write.
- **Easier to choose:** the Models page shows what each model is fast enough for, such as chat, long texts or coding, and has a filter for it.
- **Clearer message:** if a model doesn't fit in memory, MyAI says how much is missing and carries on once there is enough.
- The question about usage statistics is easier to read and comes only once.
- Fixed: the token counter's details open again.
- Fixed: a chat with many large pictures could reopen without them.

### 0.2.0 (31 December 2026)

- MyAI asks once whether you want to share usage statistics. Nothing is sent unless you say yes, and you can change your mind in Settings.
- The MIT licence now comes with the program.
- Known problem: the token counter's details don't open. Fixed in 0.3.0.

### 0.1.0 (30 December 2026)

The first version.

- Checks your computer and recommends AI models that will run on it
- Chat with files, pictures and voice
- Saved chats, projects and skills
- Use it from a tablet on the same Wi-Fi

[All downloads and release notes](https://github.com/ishangupta08/MyAI/releases)

</details>
