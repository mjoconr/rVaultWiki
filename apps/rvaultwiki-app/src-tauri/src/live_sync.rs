//! Live sync: keep one Server-Sent Events connection open to the sync server
//! while a vault is unlocked and sync is set up, so a change made on another
//! device shows up here within a second or two.
//!
//! The stream (`GET /v1/vaults/{id}/events`, rVaultSync v0.2.0+) carries only
//! sequence numbers. Every `ready` / `update` whose `seq` is ahead of what this
//! device has already pulled triggers a *quiet* run of the normal sync engine;
//! if it changed anything locally the UI hears about it through the
//! `sync-remote-updated` event and refreshes itself. Events caused by our own
//! pushes simply find nothing new to apply (the sync engine's revision check
//! makes them a no-op), so no device/origin information is needed.
//!
//! Lifecycle: [`restart`] (re)starts the watcher whenever a vault is unlocked
//! or its sync settings change; [`LiveSync::stop`] aborts it when the vault
//! locks or another one is opened, so no task outlives the vault it serves.
//! It never shows an error to the user: an older server without `/events`
//! (404/405) just means "no live push", and network trouble is retried with
//! capped exponential backoff.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use rvaultwiki_core::sse::SyncEvent;
use rvaultwiki_core::sync::{self, EventsError, SyncClient, SyncReport};
use rvaultwiki_core::vault::SyncConfig;
use serde::Serialize;
use tauri::async_runtime::JoinHandle;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::Notify;

use crate::AppState;

/// Name of the Tauri event the UI listens to.
pub const REMOTE_UPDATED_EVENT: &str = "sync-remote-updated";

/// Reconnect when nothing — not even a ~25 s keepalive — arrived for this long.
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
/// Reconnect delays in seconds; the last one repeats.
const BACKOFF_SECS: [u64; 5] = [2, 4, 8, 15, 30];
/// How often an event retries a quiet sync that was skipped because another
/// sync was running, and how long it waits between tries.
const SKIPPED_RETRIES: usize = 5;
const SKIPPED_RETRY_DELAY: Duration = Duration::from_millis(1500);

/// Delay before reconnect attempt number `attempt` (0-based): 2 → 4 → 8 → 15 → 30 s, then 30 s.
pub fn backoff_delay(attempt: usize) -> Duration {
    Duration::from_secs(BACKOFF_SECS[attempt.min(BACKOFF_SECS.len() - 1)])
}

/// Payload of [`REMOTE_UPDATED_EVENT`].
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RemoteUpdate {
    pub pulled: usize,
    pub pushed: usize,
    /// Records that really changed locally (our own pushes echoed back don't count).
    pub applied: usize,
    pub conflict_copies: usize,
    /// Envelopes that could not be decrypted or verified (sync incomplete).
    pub rejected: usize,
    pub seq: i64,
}

impl RemoteUpdate {
    /// `Some` only when the sync changed what this device shows.
    pub fn from_report(r: &SyncReport) -> Option<Self> {
        let changed = r.applied > 0 || r.conflicts > 0 || r.conflict_copies > 0 || r.rejected > 0;
        changed.then_some(Self {
            pulled: r.pulled,
            pushed: r.pushed,
            applied: r.applied,
            conflict_copies: r.conflict_copies,
            rejected: r.rejected,
            seq: r.latest_seq,
        })
    }
}

/// Should a server `seq` start a sync, given the highest `seq` already pulled?
pub fn needs_pull(server_seq: i64, local_last_seq: i64) -> bool {
    server_seq > local_last_seq
}

/// What the watcher does with one stream event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventAction {
    /// Already up to date (or an echo of what we pulled): do nothing.
    Ignore,
    /// The server is ahead: run a quiet sync.
    Sync,
}

/// Decide what to do with `ev` given the highest `seq` this device has pulled.
/// `ready` (sent on every (re)connect) catches up on anything missed while
/// offline; `update` is the live push. Both are just "is the server ahead?".
pub fn event_action(ev: &SyncEvent, local_last_seq: i64) -> EventAction {
    if ev.seq().is_some_and(|seq| needs_pull(seq, local_last_seq)) {
        EventAction::Sync
    } else {
        EventAction::Ignore
    }
}

/// What the watcher does when the stream could not be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenAction {
    /// Older server without `/events`: no live push this session, stay quiet.
    GiveUp,
    /// Token rejected: stop hammering the server until settings change or a
    /// manual / foreground sync succeeds.
    Park,
    /// Network or server trouble: back off and try again.
    Retry,
}

pub fn open_action(e: &EventsError) -> OpenAction {
    match e {
        EventsError::Unsupported => OpenAction::GiveUp,
        EventsError::Unauthorized => OpenAction::Park,
        // Handled before this is called (member copy deleted if applicable).
        EventsError::AccessEnded(_) => OpenAction::Park,
        EventsError::Other(_) => OpenAction::Retry,
    }
}

/// Handle to the (at most one) running watcher plus the sync-in-progress counter.
pub struct LiveSync {
    task: StdMutex<Option<JoinHandle<()>>>,
    /// Wakes a watcher that is sleeping in backoff or parked after a 401/403.
    pub(crate) wake: Arc<Notify>,
    /// Number of syncs currently running or queued on the vault lock.
    running: AtomicUsize,
}

impl Default for LiveSync {
    fn default() -> Self {
        Self {
            task: StdMutex::new(None),
            wake: Arc::new(Notify::new()),
            running: AtomicUsize::new(0),
        }
    }
}

/// Marks a sync as in progress for as long as it lives.
pub struct SyncRunning<'a>(&'a AtomicUsize);

impl Drop for SyncRunning<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl LiveSync {
    /// Abort the watcher (vault locked / switched / sync settings changed).
    pub fn stop(&self) {
        if let Some(h) = self.task.lock().ok().and_then(|mut t| t.take()) {
            h.abort();
        }
    }

    /// Nudge a watcher that is waiting to reconnect (after a successful manual
    /// or foreground sync, so it doesn't sit out its backoff).
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// A manual / foreground sync is starting: always allowed, but visible to
    /// quiet syncs so they don't pile up behind it.
    pub fn begin_manual(&self) -> SyncRunning<'_> {
        self.running.fetch_add(1, Ordering::SeqCst);
        SyncRunning(&self.running)
    }

    /// A quiet (background) sync wants to start: `None` if one is already running.
    pub fn try_begin_quiet(&self) -> Option<SyncRunning<'_>> {
        self.running
            .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| SyncRunning(&self.running))
    }

    /// `true` while a watcher task is installed (for tests / diagnostics).
    #[cfg(test)]
    fn has_task(&self) -> bool {
        self.task.lock().map(|t| t.is_some()).unwrap_or(false)
    }

    pub(crate) fn install(&self, handle: JoinHandle<()>) {
        if let Ok(mut t) = self.task.lock() {
            if let Some(old) = t.replace(handle) {
                old.abort();
            }
        }
    }
}

/// (Re)start the watcher for the vault that is currently unlocked: stops any
/// old one first, and starts a new one only if that vault has sync configured.
/// Never more than one connection: the old task is aborted before the new one
/// is installed.
pub async fn restart(app: &AppHandle) {
    let state = app.state::<AppState>();
    state.live.stop();
    let target = {
        let guard = state.vault.lock().await;
        guard.as_ref().and_then(|v| {
            let cfg = v.sync_config().ok().flatten()?;
            Some((v.vault_id().to_string(), cfg))
        })
    };
    let Some((vault_id, cfg)) = target else {
        return;
    };
    let wake = state.live.wake.clone();
    let handle = tauri::async_runtime::spawn(watch(app.clone(), wake, vault_id, cfg));
    state.live.install(handle);
}

/// Outcome of one attempt at a quiet sync.
#[derive(Debug, PartialEq, Eq)]
enum Quiet {
    /// Ran (or found nothing to do, or failed quietly — offline, busy server).
    Done,
    /// Another sync was running; worth trying again shortly.
    Skipped,
    /// The vault was locked underneath us: the watcher should end.
    Locked,
}

/// Run one quiet sync on behalf of the watcher.
async fn quiet_sync(app: &AppHandle, server_seq: i64) -> Quiet {
    let state = app.state::<AppState>();
    let Some(_running) = state.live.try_begin_quiet() else {
        return Quiet::Skipped; // a manual or foreground sync is already doing the work
    };
    let mut guard = state.vault.lock().await;
    let Some(v) = guard.as_mut() else {
        return Quiet::Locked;
    };
    // Re-check under the lock: another sync may have pulled this already.
    if !needs_pull(server_seq, v.last_seq().unwrap_or(0)) {
        return Quiet::Done;
    }
    let Ok(Some(cfg)) = v.sync_config() else {
        return Quiet::Done;
    };
    let Ok(client) = SyncClient::from_config(&cfg) else {
        return Quiet::Done;
    };
    let vault_id = v.vault_id().to_string();
    let report = match sync::sync_vault(v, &client).await {
        Ok(r) => r,
        Err(e) => {
            drop(guard);
            // 403 token_revoked / 410 vault_wiped on a member vault: delete it.
            crate::shared::handle_sync_error(app, &vault_id, &e).await;
            return Quiet::Done; // otherwise quiet: offline / busy server; the next trigger retries
        }
    };
    drop(guard);
    // Reconcile mounted shared vaults before notifying the UI so newly synced
    // mounts are already open when the sidebar reloads.
    crate::mounts::reconcile_mounts(app).await;
    crate::directory::on_vault_unlocked(app).await;
    if let Some(update) = RemoteUpdate::from_report(&report) {
        let _ = app.emit(REMOTE_UPDATED_EVENT, update);
    }
    Quiet::Done
}

async fn sleep_or_wake(wake: &Notify, delay: Duration) {
    tokio::select! {
        _ = tokio::time::sleep(delay) => {}
        _ = wake.notified() => {}
    }
}

async fn local_seq(app: &AppHandle) -> Option<i64> {
    let state = app.state::<AppState>();
    let guard = state.vault.lock().await;
    guard.as_ref().map(|v| v.last_seq().unwrap_or(0))
}

/// The watcher task: connect, react to events, reconnect with capped backoff.
async fn watch(app: AppHandle, wake: Arc<Notify>, vault_id: String, cfg: SyncConfig) {
    let Ok(client) = SyncClient::from_config(&cfg) else {
        return;
    };
    let mut attempt = 0usize;
    loop {
        match client.open_events(&vault_id, IDLE_TIMEOUT).await {
            Err(EventsError::AccessEnded(end)) => {
                crate::shared::handle_access_end(&app, &vault_id, end).await;
                return;
            }
            Err(e) => match open_action(&e) {
                // Older server (rVaultSync v0.1.0): no live push. Quietly give
                // up for this session; foreground / periodic / manual sync
                // still work.
                OpenAction::GiveUp => return,
                // Wait for new settings (which restart us) or a successful
                // manual / foreground sync.
                OpenAction::Park => {
                    wake.notified().await;
                    attempt = 0;
                    continue;
                }
                OpenAction::Retry => {}
            },
            Ok(mut stream) => {
                // Any `Ok(None)` (server closed) or `Err` (idle / network) ends
                // the loop and falls through to the backoff + reconnect below.
                while let Ok(Some(ev)) = stream.next_event().await {
                    if let Some(end) = rvaultwiki_core::membership::access_end_from_event(&ev) {
                        crate::shared::handle_access_end(&app, &vault_id, end).await;
                        return;
                    }
                    let Some(ev_seq) = ev.seq() else {
                        continue;
                    };
                    if matches!(ev, SyncEvent::Ready { .. }) {
                        attempt = 0;
                    }
                    let Some(local) = local_seq(&app).await else {
                        return; // vault was locked underneath us
                    };
                    if event_action(&ev, local) == EventAction::Ignore {
                        continue;
                    }
                    for _ in 0..SKIPPED_RETRIES {
                        match quiet_sync(&app, ev_seq).await {
                            Quiet::Done => break,
                            Quiet::Locked => return,
                            Quiet::Skipped => tokio::time::sleep(SKIPPED_RETRY_DELAY).await,
                        }
                    }
                }
            }
        }
        sleep_or_wake(&wake, backoff_delay(attempt)).await;
        attempt = attempt.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rvaultwiki_core::sse::{SseFrame, SseParser};

    #[test]
    fn backoff_is_2_4_8_15_30_then_capped() {
        let secs: Vec<u64> = (0..8).map(|i| backoff_delay(i).as_secs()).collect();
        assert_eq!(secs, vec![2, 4, 8, 15, 30, 30, 30, 30]);
        assert_eq!(backoff_delay(usize::MAX).as_secs(), 30);
    }

    #[test]
    fn only_a_newer_server_seq_needs_a_pull() {
        assert!(needs_pull(1104, 1103));
        assert!(!needs_pull(1103, 1103));
        assert!(!needs_pull(10, 1103));
    }

    #[test]
    fn events_are_dispatched_by_seq() {
        let up = SyncEvent::Update { seq: 12, count: 2 };
        assert_eq!(event_action(&up, 11), EventAction::Sync);
        assert_eq!(
            event_action(&up, 12),
            EventAction::Ignore,
            "echo of what we pulled"
        );
        assert_eq!(event_action(&up, 40), EventAction::Ignore);
        // `ready` after a reconnect catches up on what was missed offline…
        let ready = SyncEvent::Ready { seq: 30 };
        assert_eq!(event_action(&ready, 20), EventAction::Sync);
        // …and is a no-op when nothing was missed.
        assert_eq!(event_action(&ready, 30), EventAction::Ignore);
        // a fresh vault (seq 0) against an empty server does nothing
        assert_eq!(
            event_action(&SyncEvent::Ready { seq: 0 }, 0),
            EventAction::Ignore
        );
    }

    #[test]
    fn raw_stream_bytes_drive_the_dispatcher() {
        let mut p = SseParser::new();
        let mut frames: Vec<SseFrame> = Vec::new();
        for chunk in [
            &b": keepalive\n\nevent: ready\ndata: {\"seq\":5}\n\nevent: upd"[..],
            &b"ate\ndata: {\"seq\":6,\"count\":1}\n\nevent: nonsense\ndata: {}\n\n"[..],
        ] {
            frames.extend(p.feed(chunk));
        }
        let actions: Vec<_> = frames
            .iter()
            .filter_map(SyncEvent::from_frame)
            .map(|e| event_action(&e, 5))
            .collect();
        assert_eq!(actions, vec![EventAction::Ignore, EventAction::Sync]);
    }

    #[test]
    fn open_errors_map_to_quiet_actions() {
        use rvaultwiki_core::Error;
        assert_eq!(open_action(&EventsError::Unsupported), OpenAction::GiveUp);
        assert_eq!(open_action(&EventsError::Unauthorized), OpenAction::Park);
        assert_eq!(
            open_action(&EventsError::Other(Error::Sync("down".into()))),
            OpenAction::Retry
        );
    }

    #[test]
    fn remote_update_only_when_something_changed_locally() {
        let echo = SyncReport {
            pulled: 3, // our own pushes coming back
            pushed: 3,
            latest_seq: 9,
            ..SyncReport::default()
        };
        assert_eq!(RemoteUpdate::from_report(&echo), None);
        let changed = SyncReport {
            pulled: 2,
            applied: 2,
            latest_seq: 11,
            ..SyncReport::default()
        };
        let u = RemoteUpdate::from_report(&changed).unwrap();
        assert_eq!((u.pulled, u.applied, u.seq), (2, 2, 11));
        let conflicted = SyncReport {
            conflict_copies: 1,
            ..SyncReport::default()
        };
        assert!(RemoteUpdate::from_report(&conflicted).is_some());
        // An incomplete sync is always reported to the UI.
        let incomplete = SyncReport {
            pulled: 1,
            rejected: 1,
            ..SyncReport::default()
        };
        assert_eq!(RemoteUpdate::from_report(&incomplete).unwrap().rejected, 1);
    }

    #[test]
    fn quiet_sync_is_skipped_while_another_runs() {
        let live = LiveSync::default();
        let q = live.try_begin_quiet().expect("first quiet sync may start");
        assert!(live.try_begin_quiet().is_none());
        drop(q);
        let m = live.begin_manual();
        assert!(live.try_begin_quiet().is_none());
        drop(m);
        assert!(live.try_begin_quiet().is_some());
    }

    #[test]
    fn stop_with_no_watcher_is_harmless() {
        let live = LiveSync::default();
        assert!(!live.has_task());
        live.stop();
        live.stop();
        live.wake();
    }
}
