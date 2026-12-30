# Getting started

**rVaultWiki** is an encrypted wiki for notes, lists and outlines, on Mac, Windows, Linux, iPhone and iPad.

## A quick tour

1. Unlock your vault. Your pages open, with the list of pages on the left.

![The main window on Mac and iPhone, showing the Welcome page](images/getting-started-1-mac-iphone.png)

2. Pick a page or outline from the list on the left.

![The page list on Mac and iPhone, with Outlines, Shared and Pages sections](images/getting-started-2-mac-iphone.png)

## Start here

| I want to… | Go to |
|---|---|
| Make my first vault | [Create a new vault](create-vault.md) |
| Use it on my other devices | [Turn on sync (optional)](turn-on-sync.md), then [Add this vault to another device](add-device.md) |
| Work with someone else | [Share a vault with someone](share-vault.md) |
| Write notes | [Pages](pages.md) and [Links](links.md) |
| Keep to-do lists with agents | [Outlines](outlines.md) |
| Store passwords | [Secrets](secrets.md) |

> **There is no password recovery.** If you forget a vault's master password, nobody can open it. Write it on the [Emergency Sheet](vaults.md#the-emergency-sheet).

Get the app from the [latest release](https://github.com/mjoconr/rVaultWiki/releases/latest), or see [Installing rVaultWiki](install.md).

<details>
<summary>More detail</summary>

rVaultWiki keeps notes in one or more **encrypted vaults**, each with its own master password. Pages are written in Markdown, and page names turn into links automatically. Passwords and API keys live in a separate encrypted secrets drawer, not in page text.

It also works as an **agent coordination outliner**: you and your AI agents can share outline pages in a separate encrypted vault, see every change in a timeline, and let agents hand you new passwords through a write-only [sealed secret drop-box](sealed-secrets.md) that only you can open.

Sync is optional and uses your own [rVaultSync](https://github.com/mjoconr/rVaultSync) server.

Questions and bug reports: [github.com/mjoconr/rVaultWiki/issues](https://github.com/mjoconr/rVaultWiki/issues). Please don't include real pages, passwords or keys.

</details>
