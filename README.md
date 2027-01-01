# MyAI: run AI models on your own PC

**Chat with AI on your own computer: no account, no subscription, and your chats stay on your PC.**

Thousands of AI models are free to download, but it's hard to tell which ones your computer can handle. MyAI checks your graphics card and memory, recommends two models that will run well, and downloads the one you pick. Then you chat, as you would with ChatGPT, even offline.

It can also make images, short videos and spoken audio, all on your own computer. MyAI is free and open source, for Windows 10 and 11, with a first test version for Macs.

### [⬇ Download MyAI for Windows](https://github.com/ishangupta08/MyAI/releases/latest/download/MyAI-Setup.exe)

9.1 MB, for 64-bit Windows.

### [⬇ Download MyAI for Mac (test version)](https://github.com/ishangupta08/MyAI/releases/latest/download/MyAI-Mac.dmg)

6.8 MB, for Macs with an M1 or newer and macOS 14 or newer. [Read this first](#on-a-mac). On Linux, [build it yourself](#build-it-yourself).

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
| Make an image | Open **Image** at the top and describe it |
| Change a picture | Press **Change this image** under it, or add your own with **+** in **Image**, then say what to change |
| Make a short video | Open **Video** and describe one scene. It has no sound |
| Have a text read aloud | Open **Audio** and choose a voice. English only for now |
| Make several things in a row | Add them one after another. They wait in a queue at the top, where you can change the order, pause it or remove something |
| Turn a chat into images, audio and video | Plan it in the chat, then press **Make images, audio or video from this chat** under the last answer. Check the list, choose a project and add it to the queue |
| See everything in one project | Choose the project under **History**. Chat, Image, Audio and Video then show only what belongs to it |
| Use a different model | Open the menu under the message box. **Smart** picks one of your downloaded models for each message |
| Use a model you downloaded yourself | Open **Models**, find **On this computer** and press **Add a model file**. It has to be a GGUF chat model. MyAI uses it where it is and never deletes it |
| Reuse instructions | Type **/** and choose a skill. Six are included, such as **/caveman** for short, blunt answers and **/canvas-design** for posters and covers. You can write your own or add ones made for Claude |
| Find an old chat | Open **History** on the left. Every chat is saved automatically |
| Group related chats | Make a **project** in the history panel. Its skills are on in all its chats |
| Continue a very long chat | Press **Compact chat**. The model works from short notes, and your messages stay in the chat |
| Save a readable copy | **Settings > Export chat** |
| Chat from an iPad or Android tablet | **Settings > Use on a tablet**, on the same Wi-Fi |
| Remove a model | Open **Models**, find it under **On this computer** and press **Delete** |

Settings also has a dark theme and lets you change where chats and models are kept.

### Images, video and speech

MyAI starts as a chat. To make things, open **Settings**, find **Images, audio and video** and switch on what you want. Each one then has its own section at the top, with its own models. Switched off, it uses no memory, and your models and finished work stay. What you ask for joins one queue, because a home computer can only make one big thing at a time. If you close MyAI, the queue is kept, and it goes on when you press **Start queue**.

The first time, MyAI offers a download for what you want to make: about 5 GB for images, 5.5 GB for video and 0.3 GB for speech. It suggests models by your graphics card and memory. If a model is too big for the graphics card alone, it can use the card and your RAM together, which is slower.

These are the times on the test laptop (GTX 1660 Ti with 6 GB, 16 GB of memory):

| | Time |
| --- | --- |
| A spoken sentence | 5 seconds |
| An image | 50 seconds |
| Changing an image | 1¼ minutes |
| A 2-second video, quick | 4 minutes |
| A 2-second video, more detail | 10½ minutes |

Images come out well. Video is more of an experiment on a laptop like this: the clips are short, simple and have no sound. MyAI tells you how long one will take before you start. A clip can be up to 5 seconds. Bigger video models should look better, but the ones in MyAI are all made for about that length.

Without a graphics card, speech works well, images are slow, and video isn't offered. MyAI unloads the chat model while it makes an image or video, and loads it again when you write. What you make is kept in the folder `created` beside your chats. Deleting a chat doesn't delete it.

Don't use this to make pictures or recordings that pass for a real person or event.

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

**Where are my files?** Chats, settings and skills are in `%LOCALAPPDATA%\MyAI`, unless you chose another folder while installing. **Settings > MyAI folder** shows which one. Models are in the folder you chose with the first download.

**Can I put MyAI on another drive?** Yes. The installer asks for two folders: one for the program and one for its data. If MyAI is installed already, close it and run the installer again with other folders. It moves everything, and nothing stays in AppData. Folders that need an administrator, such as `C:\Program Files`, don't work.

**I already have models downloaded by MyAI.** Choose their folder under **Settings > Models folder**.

**How do I update?** MyAI tells you when it starts if there is a newer version. Press **Update now**: it downloads the update, installs it and opens again in the same chat. Your chats, settings and models stay.

Versions 0.1.0 and 0.2.0 can't do this yet. If you have one of them, close MyAI, then download and run the new installer once.

**Does it slow down my computer?** Hardly, while it waits. A loaded model takes several GB of memory, so MyAI unloads it after 15 minutes without a message and loads it again when you write. You can switch that off with **Settings > Free memory when idle**. While a model answers it works hard, but your other programs go first.

**How do I uninstall?** Open Windows **Settings > Apps**, find MyAI and choose Uninstall. It asks whether to delete your chats and models too, and keeps them unless you say yes.

**The window says it needs WebView2.** Most Windows computers already have it. If yours doesn't, get it from [Microsoft](https://go.microsoft.com/fwlink/p/?LinkId=2124703) and start MyAI again.

**The model is slow.** Choose the recommendation marked **Faster**, and close games or other programs that use the graphics card.

**What does "abliterated" mean?** Someone changed the model so that it refuses fewer requests. These models are labelled, and you can hide them.

## On a Mac

Open `MyAI-Mac.dmg` and drag MyAI to Applications. The app isn't signed by Apple, so your Mac may block the first start. If it does, open **System Settings > Privacy & Security**, scroll down and choose **Open Anyway**.

This is a first test version. Chat was tested on a virtual Mac with macOS 15. Images, video, speech and voice typing haven't been tried on a Mac yet, and the engine for images and video is made for macOS 26, so it may not work on older versions. Intel Macs aren't supported.

MyAI tells you when there is a new version and opens its download page. Your chats, settings and models are in `Library/Application Support/MyAI` and stay when you replace the app. If something doesn't work, please [report it](https://github.com/ishangupta08/MyAI/issues).

## Build it yourself

You need [Rust](https://rustup.rs). On Windows, also install the Visual Studio Build Tools with the C++ workload.

```
git clone https://github.com/ishangupta08/MyAI.git
cd MyAI
cargo build --release
cargo run --release -- build
cargo run --release -- app
```

The fourth line makes the list of models from Hugging Face, which takes about 10 minutes the first time. The last one opens MyAI in your browser. MyAI is written to run on Linux too, but hasn't been tested there.

To make the Windows installer, install [Inno Setup 6](https://jrsoftware.org/isinfo.php) as well and run:

```
powershell -ExecutionPolicy Bypass -File package/build.ps1
```

To make the Mac app, use a Mac with Apple Silicon (M1 or newer) and macOS 14 or newer:

```
bash package/build-mac.sh
```

This makes `dist/MyAI-Mac.dmg`.

[How MyAI works](docs/how-it-works.md) explains how models are chosen, the terminal commands and the code.

## Thanks

[llama.cpp](https://github.com/ggml-org/llama.cpp) runs the chat and speech models, [stable-diffusion.cpp](https://github.com/leejet/stable-diffusion.cpp) makes the images and videos, and the models come from [Hugging Face](https://huggingface.co). The graphics card speeds and benchmarks are from [What Models?](https://whatmodelscanirun.com), under the MIT licence in [data/NOTICE.md](data/NOTICE.md). Searching old chats follows an idea from [MemPalace](https://github.com/MemPalace/mempalace).

## Licence

MyAI is under the [MIT licence](LICENSE): you may use, change and share it, as long as you keep the licence notice. The AI models have licences of their own, which MyAI shows before you download one.

## Changelog

<details>
<summary><b>What changed in each version</b></summary>

### 0.4.0 (1 January 2027)

- **MyAI for Mac:** a first test version for Macs with an M1 or newer.
- **Images:** describe one and MyAI makes it, or change a picture you already have.
- **Video:** short clips without sound. They take several minutes on a laptop, and MyAI says how long before you start.
- **Speech:** have a text read aloud in one of eight English voices.
- MyAI suggests the models for these by your graphics card and memory, and can use both together.
- If you ask for an image, a video or a recording in the chat, MyAI offers to make it.
- **Only what you need:** images, audio and video are off until you switch them on in Settings.
- **A section for each kind of work:** Chat, Image, Audio and Video each have their own models and keep what you made there.
- **Tabs on the Models page:** Chat, Image, Audio and Video each list only their own models, also before you switch them on. Each section shows its models as well.
- **Queue:** line up images, recordings and videos, and MyAI makes them one after another. The queue survives closing the app.
- **From plan to finished work:** plan something in a chat, and MyAI turns it into a list you can edit and send to the other sections. It all stays in one project.
- **Know before you download:** each image, video and speech model says what it is good for, the quality, size and length to expect, and what computer it needs.
- **The best chat model for each task:** the Models page names it even if your computer cannot run it, says why, and shows the best one that does run.
- **Your own models:** add a GGUF file you downloaded yourself. MyAI checks it and says whether it fits your computer.
- **More chat models:** Gemma 3n, MedGemma 1.5, MiniCPM-V 4.5 and 4.6, and MolmoWeb2 in four sizes.
- **Install it anywhere:** choose the folders for the program and for its data, on any drive. Run the installer again to move them later.
- **Your width:** choose Narrow, Medium or Wide for the work area in Settings. They use 40, 60 or 80% of the space beside the history.
- **A logo that shows work:** the star next to the name turns while a model is busy.
- **Two more skills:** `/caveman` answers in short, blunt sentences, and `/canvas-design` draws a poster or cover. Chat now shows SVG drawings as pictures.
- **Lighter:** MyAI needs far less memory to start, and the list of models opens in less than half the time. Chats you have left take at most 512 MB instead of up to 8 GB.
- **Easier to read:** the texts in the app are about a third shorter.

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
