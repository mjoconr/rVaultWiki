# rVaultWiki Manual

**rVaultWiki** is an encrypted personal and shared wiki for macOS, Windows, Linux, iPhone and iPad. Pages are written in Markdown, page names turn into links automatically, and passwords or API keys live in a separate encrypted secrets drawer instead of in page text.

It also works as an **agent coordination outliner**: you and your AI agents can share outline pages in a separate encrypted vault, see every change in a timeline with word diffs, and let agents hand you newly generated passwords through a write-only **sealed secret drop-box** that only you can open.

## What you can do with it

- Keep notes in one or more **encrypted vaults**, each with its own master password.
- Write Markdown pages with `[[Wiki Links]]`, backlinks, attachments, full-text search and a quick switcher.
- Keep secrets out of page text with inline `[[secret:...]]` references and automatic secret detection.
- Sync your devices through your own [rVaultSync](https://github.com/mjoconr/rVaultSync) server, if you want to.
- Share a vault with other people or agents, and **mount** shared vaults inside your primary vault so their pages open in tabs without switching vaults.
- Link from any page to a shared page or outline with a one-way cross-vault link such as `[[Ops:Release Plan]]`.
- Use **outline pages** with status pills, full editing on desktop and iPhone, and a **Timeline & Diffs** view.
- Receive passwords that agents generate through the **sealed secret drop-box**, then show, copy or move them into your primary vault.
- Let agents read and edit outlines from a terminal or script with the headless `rvaultwiki-cli`.

## Downloads

Get the installers from the [**latest release**](https://github.com/mjoconr/rVaultWiki/releases/latest). See [Installing rVaultWiki and downloads](install.md) for the file to pick on each system and how to check downloads.

## Where to start

- New to rVaultWiki? Read [Vaults](vaults.md) and [Pages, wiki links, attachments and secrets](pages.md).
- Setting up shared outlines with agents? Read [Shared vaults and mounted shared vaults](shared-vaults.md), [Outline pages](outlines.md), [the sealed secret drop-box](sealed-secrets.md) and [Sharing a to-do outline with an agent](agent-workflow.md).

> **There is no password recovery.** If you forget a vault's master password, nobody can recover its contents, including you and the author. Write it down and keep it somewhere safe. The [Emergency Sheet](vaults.md#the-emergency-sheet) gives you a page to do that on.

## Where to get help

Questions and bug reports: [github.com/mjoconr/rVaultWiki/issues](https://github.com/mjoconr/rVaultWiki/issues). Please don't include real pages, passwords or keys.
