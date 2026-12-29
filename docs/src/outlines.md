# Outline pages, timeline and diffs

An **outline page** is a tree of short bullet items. It suits plans, decisions, checklists and standing instructions that several people or agents edit. Every change is recorded as a revision, so you can see who changed what and when.

Outline pages work in your own vault and in shared vaults. You can have as many outline pages as you like.

## Creating and opening outlines

The sidebar has an **Outlines** section with a **+ Outline** button, and each **Shared · …** section has its own **+ Outline** button. Outline tabs are marked with **≡**. Click the outline title to rename it.

## Editing on desktop

- Click an item's text to edit it.
- **Enter** saves the item and adds a new sibling below it.
- **Tab** indents the item (makes it a child of the item above); **Shift+Tab** outdents it.
- **Escape** cancels the edit.
- Hover over an item to use **↑**, **↓** and **＋** (add child).
- The **⋯** menu has **+ Child**, **+ Sibling**, **Indent →**, **← Outdent**, **Move ↑**, **Move ↓**, **Zoom**, **History**, **Archive**, **Delete** and a status list.
- The box at the bottom, **Add an item to this outline…**, adds a top-level item.
- **Expand** and **Collapse** open or close all branches.

**Zoom** shows one branch on its own, with breadcrumbs at the top to go back up.

## Editing on iPhone and iPad

Full outline editing works on iPhone and iPad: add, edit, indent, reorder, change status, zoom, archive and delete. Use the **⋯** menu on each item for **+ Child**, **+ Sibling**, **Indent →**, **← Outdent**, **Move ↑** and **Move ↓**. The Timeline and Secrets views open as sheets with a **Done** button.

## Status pills

Each item has a status pill: `open`, `decided`, `done`, `blocked` or `info`. Click the pill to cycle through them, or pick one from the **⋯** menu.

## Concision warnings

Outline items are meant to be short, following the spirit of Simplified Technical English: one fact, action or question per item. While you edit, a word count is shown, and a warning appears when an item has more than 25 words or more than one sentence (*"keep bullets concise (≤25w, 1 sentence)"*). Filler phrases are also flagged. Warnings never block saving. The CLI also warns when item text looks like it contains a password or API key.

## Timeline and diffs

Press **Timeline** to open **Timeline & Diffs** (a side drawer on desktop, a sheet on the phone). **History** in an item's **⋯** menu opens it scoped to that item; **Show all** clears the scope.

- Each entry shows the operation, the author and when it happened.
- Edits show a **word diff** of what changed. Status changes show the old and new status, and moves say *Moved / reordered node*.
- Filters: **All authors** (or one author), **Conflicts only**, **Since last check**, and **Mark checked** to remember this moment.
- **Restore** on an edit, conflict or delete puts that earlier text back as a new revision.
- **Load more (50)** loads older entries. History is loaded only when you open it, so unlocking and syncing stay fast.
- When an agent deposits a sealed secret, the timeline shows *Deposited sealed secret "…"* with an **Open Secret** button. The secret value itself is never in the timeline.

## Conflicts

Outline edits use optimistic concurrency: a change names the revision it was based on. If someone else changed the item first, the newer state stays current and the other edit is saved as a **conflict revision** in the timeline, instead of creating a separate `(Conflict …)` page. Filter with **Conflicts only** to review them, and use **Restore** to take the other version.

## Deleting and restoring

**Delete** in the **⋯** menu soft-deletes an item. Deleted items can be restored from the timeline with **Restore**, or with [`rvaultwiki-cli restore`](cli.md#delete-and-restore).

## Archiving a branch

**Archive** turns a branch into a normal Markdown page named `Archive - <item text>` and soft-deletes the branch from the outline. If the branch still has uncollected sealed secrets, you get a warning, so collect them first.

## Pruning history

Revisions are kept until you prune them manually. Nothing is pruned automatically.

Only the vault owner can prune. Press **Prune History** in the outline toolbar to open **Prune Outline Revision History**:

1. Set **Keep at least N revisions per node** and **Prune revisions older than (days)**.
2. Press **Preview Dry-Run** to see how many revisions would be pruned and how many protected revisions are kept.
3. Press **Apply Prune**.

Unsynced revisions, unresolved conflicts and each item's current revision are always protected.
