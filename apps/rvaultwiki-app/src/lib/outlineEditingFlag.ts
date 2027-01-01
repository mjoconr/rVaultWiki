/**
 * Outline "editing" flag: while an outline is open and an item is being edited
 * (or the quick-add box has text), the app keeps a synced marker for that
 * outline so agents hold their notices until editing stops.
 *
 * The marker expires on its own about 2 minutes after the last refresh, so a
 * crash or a closed laptop leaves nothing stuck. It is refreshed every 45 s
 * while editing continues.
 */

export const EDITING_REFRESH_MS = 45_000;

/** Is the user editing this outline right now? */
export function outlineIsBeingEdited(s: {
  /** An item is open in edit mode. */
  itemEditing: boolean;
  /** Text typed in the "Add an item" box that has not been added yet. */
  quickAddText: string;
}): boolean {
  return s.itemEditing || s.quickAddText.trim().length > 0;
}

export interface EditingFlagIo {
  set: () => Promise<unknown>;
  clear: () => Promise<unknown>;
  /** Push the marker to the sync server without redrawing the outline. */
  sync: () => Promise<unknown>;
}

interface Timers {
  setInterval: (fn: () => void, ms: number) => unknown;
  clearInterval: (id: unknown) => void;
}

/**
 * Keeps one outline's marker in step with whether it is being edited.
 * Writes are queued so a clear never overtakes an earlier set.
 */
export class OutlineEditingFlag {
  private active = false;
  private timer: unknown = null;
  private chain: Promise<void> = Promise.resolve();
  private disposed = false;

  private io: EditingFlagIo;
  private timers: Timers;
  private refreshMs: number;

  constructor(
    io: EditingFlagIo,
    timers: Timers = {
      setInterval: (fn, ms) => setInterval(fn, ms),
      clearInterval: (id) => clearInterval(id as ReturnType<typeof setInterval>),
    },
    refreshMs: number = EDITING_REFRESH_MS,
  ) {
    this.io = io;
    this.timers = timers;
    this.refreshMs = refreshMs;
  }

  get isActive(): boolean {
    return this.active;
  }

  /** Call whenever the editing state may have changed. */
  update(editing: boolean): void {
    if (this.disposed || editing === this.active) return;
    this.active = editing;
    if (editing) {
      this.write(() => this.io.set());
      this.timer = this.timers.setInterval(() => this.refresh(), this.refreshMs);
    } else {
      this.stopTimer();
      this.write(() => this.io.clear());
    }
  }

  /** Periodic refresh while editing continues. */
  refresh(): void {
    if (this.disposed || !this.active) return;
    this.write(() => this.io.set());
  }

  /** The outline closed: stop refreshing and clear the marker if it was set. */
  dispose(): void {
    if (this.disposed) return;
    this.stopTimer();
    if (this.active) {
      this.active = false;
      this.write(() => this.io.clear());
    }
    this.disposed = true;
  }

  /** Resolves when all queued writes so far have finished (for tests). */
  idle(): Promise<void> {
    return this.chain;
  }

  private stopTimer(): void {
    if (this.timer !== null) {
      this.timers.clearInterval(this.timer);
      this.timer = null;
    }
  }

  private write(op: () => Promise<unknown>): void {
    this.chain = this.chain
      .then(async () => {
        try {
          await op();
        } catch {
          return; // nothing written: nothing to sync
        }
        try {
          await this.io.sync();
        } catch {
          // Offline: the marker syncs with the next normal sync, or expires.
        }
      })
      .catch(() => {});
  }
}
