# PoolReads

PoolReads splits audiobooks into short, numbered clips for simple MP3 players, such as swim headphones
with no screen. Each clip starts by saying where you are ("Chapter 3, part 2" or "1 hour, 20 minutes"), so you
can find your place without looking.

- Splits at chapter markers, then at natural pauses, so clips don't cut off mid-sentence where it can be helped.
- Announces the chapter and part, or how far into the book you are, at the start of each clip.
- Copies clips to the player one at a time and in order, for players that ignore file names.
- Works with podcasts and music too, and doesn't need anything else installed to handle audio.

It's a desktop app made with Tauri 2, Rust and Vue 3. It was made for the Shokz OpenSwim Pro on Windows. Signing in to
Audible and converting a book have been tried on a Mac with an Apple chip too. On Intel Macs and Linux, only the
automated tests have been run. Copying to a player hasn't been tried on a Mac or Linux.

## How to use it

1. **Add a book.** Drop files into the Convert tab. For a book in your own Audible library, sign in on the
   Audible tab, choose Get, then Add to Convert.
2. **Choose how to split it.** Set a length for each clip. The list on the right shows the MP3s you'll get.
3. **Copy it over.** Plug in your player, pick it under Copy to, then choose Convert and copy. Eject the
   player before you unplug it.

## Download

Installers for Windows, macOS and Linux are on the [Releases page](https://github.com/ispysoftware/poolreads/releases),
with a list of which file is for which computer. They aren't signed, so Windows and macOS warn you about them. Only
install a copy from that page.

### Windows

Download the file ending in `_x64-setup.exe` and open it. **Windows will probably warn you: choose More info, then Run
anyway.**

![Drawing of the Windows warning. First choose More info, then choose Run anyway.](docs/windows-warning.svg)

Or open PowerShell, paste this and press Enter. It downloads PoolReads, installs it and opens it, usually without that
warning. Run it again to update. You can read [the script](install-windows.ps1) first.

```
irm https://raw.githubusercontent.com/ispysoftware/poolreads/main/install-windows.ps1 | iex
```

If Smart App Control is on in Windows 11, it may block PoolReads whichever way you install it.

### Mac

You need macOS 13 or later. The quickest way is to open Terminal, paste this and press Return. It downloads the right
version, puts PoolReads in Applications and opens it, without a warning. Run it again to update. You can read
[the script](install-mac.sh) first.

```
curl -fsSL https://raw.githubusercontent.com/ispysoftware/poolreads/main/install-mac.sh | bash
```

Or download the `.dmg` for your Mac. The first time you open the app, macOS says "Apple could not verify PoolReads is
free of malware". Choose **Done**, not Move to Trash. Then open **System Settings > Privacy & Security**, scroll down
and choose **Open Anyway**. If the icon only bounces in the Dock, that message is waiting for you, perhaps behind
another window.

### Linux

Download the `.deb` for Ubuntu 22.04, Debian 12 or newer, or the `.rpm` for Fedora and similar.

## Build it yourself

1. Install [Rust](https://rustup.rs) and Node 22.12 or later, plus the
   [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your system.
   On Windows that's the Visual Studio C++ build tools.
2. Then, in this folder:

```
npm install
npm run tauri dev      # run it
npm run tauri build    # make an installer for the system you're on
```

## Updates

Each time it opens, PoolReads asks GitHub for the version number of the newest release. If that's newer than yours, a
line at the top links to the download page. Nothing is downloaded or installed by itself, and you can skip a version.

## What it reads

MP3, M4A and M4B (AAC or Apple Lossless), raw AAC, FLAC, WAV and OGG Vorbis. It doesn't read WMA or Opus,
and it skips copy-protected files. The clips it makes are MP3s.

## Audible books

The Audible tab lists the books in your own Audible library. Pick one and the app downloads it and saves it as
an M4B file, ready to split into clips. It's meant for personal use with books you've bought.
Audible's terms and the law where you live may limit what you can do with your downloads, so check
what applies to you.

It uses [audible-cli](https://github.com/mkb79/audible-cli), a separate program, to sign in, list your library
and download. The app looks for it in a folder you choose, next to its own executable, on PATH, then in
`~/.local/bin`. If it isn't in any of those, the app installs it the first time you open the tab. It downloads
[uv](https://github.com/astral-sh/uv) from PyPI, checks it against PyPI's SHA-256 checksum, and has it install
audible-cli with a Python of its own.

- That copy goes in the app's local data folder under `audible-cli` (on Windows,
  `%LOCALAPPDATA%\com.developerinabox.poolreads\audible-cli`). It isn't updated by itself. To get a
  newer one, close the app, delete that folder and open the Audible tab again.
- If you use your own copy, install it with `uv tool install audible-cli --with "audible>=0.13.1"`. Audible
  refuses downloads to a sign-in made with an older `audible` library
  ([details](https://github.com/mkb79/audible-cli/issues/337)), so sign in again if yours is older.
- Signing in happens on Amazon's page in a separate window. audible-cli then registers this
  computer as a device on your Amazon account. Signing out takes it off again.
- The app keeps its own audible-cli settings, apart from any you use in a terminal, in the app's
  data folder under `audible` (on Windows, `%APPDATA%\com.developerinabox.poolreads\audible`).
  **The sign-in file there isn't password-protected, so treat that folder like a saved login and never share it.**
- Books go in `PoolReads` in your music folder unless you choose somewhere else. They're
  named `Title [ASIN].m4b`, and that name is how the app knows a book is already there.
- A stopped download carries on from where it was.

PoolReads isn't connected with or endorsed by Audible, Amazon or Shokz. Their names belong to them.

## Announcements

Choose what's said at the start of each file under Announce:

- **None** says nothing.
- **Chapter and Part** says something like "Chapter 3, part 2".
- **Time** says how far into the book the file starts, to the nearest minute, such as "1 hour, 20 minutes". The
  first file says "Beginning". If a book comes as several files with the same album name, the time carries on
  from one to the next.

How they work:

- The words are recordings built into the app, so they're the same on every system and nothing goes online.
  They're played about as loud as the audio that follows.
- Numbers come from chapter titles, whether they're written as "Chapter 12", "Chapter Twelve", "Chapter XII"
  or "12. The Fall". Common titles such as "Prologue" and "Opening Credits" are said too.
- Other names can't be said. Those chapters are counted instead, or called "track" and their place in the
  book if other chapters have numbers of their own.
- A file with no chapters only gets part numbers. If there are several files, ones without a number in
  their title are "Track 1", "Track 2" and so on.
- MP3s that are cut without re-encoding stay that way. Only the announcement is new audio.

`tools/make_voice.py` made the recordings (`src-tauri/voice.zip`) with the British voice "George" from
[Kokoro](https://huggingface.co/hexgrad/Kokoro-82M). You only need it to change the voice or the words.

## How it works

- `src/App.vue` is the main interface, and `src/Audible.vue` is the Audible tab.
- `src-tauri/src/engine.rs` plans the parts, finds pauses and copies files. It doesn't depend on Tauri.
- `src-tauri/src/audio.rs` decodes audio with Symphonia and encodes MP3s with LAME.
- `src-tauri/src/aac.rs` decodes the kinds of AAC that Symphonia can't, with FDK AAC.
- `src-tauri/src/mp3.rs` finds the frames in MP3s, cuts them without re-encoding and writes tags.
- `src-tauri/src/speech.rs` works out what to say at the start of each part and puts the recordings together.
- `src-tauri/src/mp4.rs` reads M4B chapters and turns Audible downloads into M4B files.
- `src-tauri/src/audible.rs` runs audible-cli and saves the books. It doesn't depend on Tauri either.
- `src-tauri/src/install.rs` installs audible-cli when there's no copy of it.
- `src-tauri/src/update.rs` asks GitHub whether there's a newer version.
- `src-tauri/src/lib.rs` holds the commands the interface calls.

Files are split at chapter markers. Anything still more than 1.4 times the target length is
split again at the best pause near each ideal cut (quieter than -35 dB for at least 0.4 s).
Cuts with no pause nearby are marked "rough cut" in the list.

Parts are converted several at a time into a temporary folder, then copied one at a time, because
many basic players play files in the order they were written. Some seem to go by the files' times,
which a FAT drive only keeps to two seconds, so each file is given a time two seconds after the one
before, starting after any audio already on the player. That puts the last ones a few minutes ahead of
the clock. Existing files are never overwritten, and a cancelled or failed copy removes only what it wrote.

## Tests

`cargo test` in `src-tauri`. They use short made-up recordings and need nothing installed. The Audible and
download tests use a shell-script stand-in for audible-cli, so they only run on macOS and Linux and never go online.
`cargo test --test install_online -- --ignored` does the real installation in a temporary folder.

GitHub runs all of these on Windows, macOS and Linux for every pull request and every change to `main`
(`.github/workflows/build.yml`). It also builds the installers, installs the app and opens it with a test book.

## Making a release

Raise `version` in `src-tauri/tauri.conf.json` and merge that into `main`. GitHub then puts the installers of every
system that passed, and the full source, in a draft on the Releases page. Try them, then publish the draft. Until it's
published, each change to `main` replaces the draft.

## Licence

PoolReads is under the [GNU General Public License v3.0](LICENSE), with [an exception](LICENSE-EXCEPTION.md) that
allows it to be combined with the FDK AAC library. The libraries and voice it uses have
licences of their own, listed in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
