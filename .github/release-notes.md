PoolReads splits audiobooks into short, numbered clips for simple MP3 players, such as swim headphones with no
screen. Each clip starts by saying where you are ("Chapter 3, part 2" or "1 hour, 20 minutes").

## Which file to download

| Your computer | File ending in |
| --- | --- |
| Windows | `_x64-setup.exe` |
| Mac with an Apple chip (M1 or later) | `_aarch64.dmg` |
| Mac with an Intel chip | `_x64.dmg` |
| Ubuntu 22.04, Debian 12 or newer | `_amd64.deb` |
| Fedora and similar | `.x86_64.rpm` |

These copies aren't signed, so Windows and macOS warn you about them. Only install a copy from this page.

## Windows

**Windows will probably warn you: choose More info, then Run anyway.**

![Drawing of the Windows warning. First choose More info, then choose Run anyway.](https://raw.githubusercontent.com/ispysoftware/poolreads/main/docs/windows-warning.svg)

Or paste this into PowerShell and press Enter to download, install and open it, usually without that warning
([read the script](https://github.com/ispysoftware/poolreads/blob/main/install-windows.ps1)):

```
irm https://raw.githubusercontent.com/ispysoftware/poolreads/main/install-windows.ps1 | iex
```

If Smart App Control is on in Windows 11, it may block PoolReads whichever way you install it.

## Mac

You need macOS 13 or later. The quickest way is to paste this into Terminal and press Return. It installs and opens the
right version, without a warning ([read the script](https://github.com/ispysoftware/poolreads/blob/main/install-mac.sh)):

```
curl -fsSL https://raw.githubusercontent.com/ispysoftware/poolreads/main/install-mac.sh | bash
```

If you use the `.dmg`, macOS says "Apple could not verify PoolReads is free of malware". Choose **Done**, not Move to
Trash. Then open **System Settings > Privacy & Security**, scroll down and choose **Open Anyway**. If the icon only
bounces in the Dock, that message is waiting for you, perhaps behind another window.

## What's been tried

- **Windows:** everything, with a Shokz OpenSwim Pro.
- **Mac with an Apple chip:** signing in to Audible and converting a book. Copying to a player hasn't been tried.
- **Intel Mac and Linux:** only the automated tests, which install the app and open a test book.

## Licences and source

PoolReads is under the GNU GPL 3.0, with an exception for the FDK AAC library. Each installer includes the licences of
everything in it, in a `licences` folder beside the app. FDK AAC's licence grants no patent rights. The full source,
including the libraries, is in the file ending in `-source-with-libraries.tar.xz`.

PoolReads isn't connected with or endorsed by Audible, Amazon or Shokz.
