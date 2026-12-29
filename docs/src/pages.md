# Pages, wiki links, attachments and secrets

## Writing pages

Pages are written in Markdown in a monospace editor with **Edit**, **Split** and **View** modes. Tables, fenced code blocks and collapsible `<details>` blocks all render. **Insert Table** and **Insert Log / Text Dump** add ready-made blocks.

Pasting gives plain text by default. **Cmd/Ctrl+Shift+V** converts copied HTML to Markdown, including headings, lists, links, code and tables.

## Wiki links

- Any page name or alias in the text becomes a link automatically. Longest names match first, and matching respects word boundaries. Links are never added inside code, URLs or existing links.
- Write `[[New Page]]` to link to a page. If it does not exist yet, clicking the link creates it.
- **Cmd/Ctrl-click** follows a link in the editor.
- Each page lists its **backlinks**.
- **Cmd/Ctrl+K** opens the quick switcher. Full-text search never indexes secret values.

To link to a page or outline in a mounted shared vault, see [one-way cross-vault links](shared-vaults.md#one-way-cross-vault-links). A `[[Title]]` link also opens an outline page with that title.

## Attachments

Drop or paste images and files into a page. Images show inline; other files have **Save As…**. Every attachment is encrypted inside the vault. Pasted images become encrypted attachments.

## Secrets

Secrets such as API keys and passwords belong in the **secrets drawer**, not in page text. Each secret has a type (API key, token, password, private key, connection string or generic). The page keeps only a reference such as `[[secret:<id>|Label]]`, which shows as the label.

Each secret has **Show/Hide**, **Copy**, **Edit** and **Delete**. **Copy** is done in the app's Rust backend, so the value never reaches the web view, and the clipboard clears after 30 seconds (and when the vault locks).

## Secret detection

rVaultWiki looks for secrets left in page text: provider API keys, JWTs, Bearer tokens, PEM private keys, connection strings with passwords, and `password = …` style assignments. Placeholders such as `xxxx` and `<your-key>` are ignored. When it finds some, a banner reads *"Detected N secret(s) — Move to Secrets"*, and one click moves them into the drawer. Any secret still in page text shows as `••••••`.
