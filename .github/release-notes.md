PoolReads splits audiobooks into short, numbered clips for simple MP3 players, such as swim headphones with no
screen. Each clip starts by saying where you are ("Chapter 3, part 2").

## Which file to download

| Your computer | File ending in |
| --- | --- |
| Windows | `_x64-setup.exe` |
| Mac with an Apple chip (M1 or later) | `_aarch64.dmg` |
| Mac with an Intel chip | `_x64.dmg` |
| Ubuntu 22.04, Debian 12 or newer | `_amd64.deb` |
| Fedora and similar | `.x86_64.rpm` |

Macs need macOS 13 or later. The quickest way to install on a Mac is to open Terminal, paste this and press Return. It
downloads the right version, puts PoolReads in Applications and opens it, without the warning below.
[Read the script](https://github.com/ispysoftware/poolreads/blob/main/install-mac.sh) first if you like.

```
curl -fsSL https://raw.githubusercontent.com/ispysoftware/poolreads/main/install-mac.sh | bash
```

## The first time you open it

These copies aren't signed, so Windows and macOS warn you about them.

- **Windows** may say "Windows protected your PC". Choose **More info**, then **Run anyway**. If Smart App Control
  is on, Windows may block it with no way round that.
- **macOS** says "Apple could not verify PoolReads is free of malware". Choose **Done**, not Move to Trash. Then
  open **System Settings > Privacy & Security**, scroll down and choose **Open Anyway**. If the icon only bounces in
  the Dock, that message is waiting for you, perhaps behind another window.

Only do this with a copy you downloaded from this page.

## Licences and source

PoolReads is under the GNU GPL 3.0, with an exception for the FDK AAC library. Each installer includes the licences of
everything in it, in a `licences` folder beside the app. FDK AAC's licence grants no patent rights. The full source,
including the libraries, is in the file ending in `-source-with-libraries.tar.xz`.

PoolReads isn't connected with or endorsed by Audible, Amazon or Shokz.
