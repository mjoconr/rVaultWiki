//! Page-open latency on a realistic 450-page vault (run in debug mode too).
//!
//! Opening a page must not scale with the size of the vault: backlinks and
//! the link matcher are cached inside the unlocked `Vault` and updated
//! incrementally, and `stats()` does not re-scan every page for secrets.

use std::time::{Duration, Instant};

use rvaultwiki_core::crypto::KdfParams;
use std::collections::HashMap;

use rvaultwiki_core::model::*;
use rvaultwiki_core::wiki::LinkMatcher;
use rvaultwiki_core::Vault;
use uuid::Uuid;

const PAGES: usize = 450;
/// Generous ceiling for one warm page-open step, even in an unoptimised debug build.
/// Shared CI runners (especially Windows) are slower and far noisier, so they
/// get a wide margin; local runs stay strict.
fn budget() -> Duration {
    if std::env::var_os("CI").is_some() {
        Duration::from_millis(1000)
    } else {
        Duration::from_millis(75)
    }
}

fn topic(i: usize) -> String {
    const W: [&str; 12] = [
        "Router", "Server", "Wombat", "Invoice", "Backup", "Mailbox", "Printer", "Vendor",
        "Firewall", "Ledger", "Payroll", "Network",
    ];
    format!("{} {}", W[i % W.len()], i)
}

fn body(i: usize) -> String {
    let mut s = String::new();
    s.push_str(&format!("# {}\n\n", topic(i)));
    for line in 0..40 {
        let a = (i * 7 + line * 13) % PAGES;
        let b = (i * 11 + line * 5) % PAGES;
        s.push_str(&format!(
            "- Line {line}: see {} and [[{}]] about the quarterly review, contact bob@example.com or https://example.com/path/{i}/{line}\n",
            topic(a),
            topic(b),
        ));
    }
    if i.is_multiple_of(9) {
        s.push_str("Paypal Accounts\nUsername: accounts@example.com\npassword: Wombat#99xQ\n");
    }
    s.push_str("```\nlet x = 1; // code is skipped\n```\n");
    s
}

fn big_vault(dir: &std::path::Path) -> (Vault, Vec<Uuid>) {
    let mut v = Vault::create_with_kdf(
        dir.join("perf.vault"),
        "Perf",
        "correct horse battery",
        KdfParams::insecure_for_tests(),
    )
    .unwrap();
    let pages: Vec<Page> = (0..PAGES).map(|i| Page::new(&topic(i), &body(i))).collect();
    let ids = pages.iter().map(|p| p.id).collect();
    v.import_batch(pages, vec![], vec![]).unwrap();
    (v, ids)
}

fn time<T>(label: &str, f: impl FnOnce() -> T) -> (T, Duration) {
    let t = Instant::now();
    let r = f();
    let d = t.elapsed();
    eprintln!("  {label:<34} {d:>12.3?}");
    (r, d)
}

#[test]
fn opening_a_page_is_fast_on_a_450_page_vault() {
    let dir = tempfile::tempdir().unwrap();
    let (mut v, ids) = big_vault(dir.path());
    assert_eq!(v.page_count(), PAGES);
    eprintln!("page-open timings ({PAGES} pages):");

    // What `get_page` does, in order. First call may build the caches.
    let id = ids[100];
    let body = v.page(id).unwrap().body_md.clone();
    time("first backlinks (cold cache)", || v.backlinks_for(id));
    time("first find_links (cold cache)", || {
        v.find_links(&body, Some(id))
    });

    let mut worst = Duration::ZERO;
    for &id in ids.iter().step_by(15) {
        let body = v.page(id).unwrap().body_md.clone();
        let t = Instant::now();
        let _ = v.page(id).cloned();
        let _ = v.find_links(&body, Some(id));
        let back = v.backlinks_for(id);
        let _ = v.secrets_for(id);
        let _ = v.detect_secrets(id).unwrap();
        let _ = v.attachments_for(id);
        let d = t.elapsed();
        worst = worst.max(d);
        assert!(!back.is_empty(), "page {id} should have backlinks");
    }
    eprintln!("  worst full get_page over 30 pages {worst:>12.3?}");
    assert!(worst < budget(), "get_page took {worst:?}");

    let (_, d) = time("list_pages", || v.list_pages());
    assert!(d < budget());
    let (_, d) = time("stats", || v.stats());
    assert!(d < budget(), "stats must not re-scan every page: {d:?}");
    let (_, d) = time("recent_pages", || v.recent_pages(20));
    assert!(d < budget());
    let (_, d) = time("ui_state", || v.ui_state().unwrap());
    assert!(d < budget());
    let (_, d) = time("set_ui_state", || {
        let mut ui = v.ui_state().unwrap();
        ui.open_tab_page_ids = ids[..5].to_vec();
        v.set_ui_state(&ui).unwrap()
    });
    assert!(d < budget());

    // Editing a body only re-scans that one page.
    let (_, d) = time("save_page (body edit) + backlinks", || {
        let mut p = v.page(ids[3]).unwrap().clone();
        p.body_md.push_str("\nSee also Wombat 2 now.\n");
        v.save_page(p).unwrap();
        v.backlinks_for(ids[2])
    });
    assert!(
        d < budget(),
        "body edit must update links incrementally: {d:?}"
    );
}

#[test]
fn cached_links_always_match_a_full_rescan() {
    let dir = tempfile::tempdir().unwrap();
    let (mut v, ids) = big_vault(dir.path());
    // Reference: a from-scratch scan of every page, then compare *every* page's backlinks.
    let check = |v: &Vault, label: &str| {
        let matcher = LinkMatcher::new(v.pages());
        let mut expect: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        for p in v.pages() {
            for l in matcher.find_links_with(&p.body_md, Some(p.id), &p.unlinked_words) {
                if let Some(t) = l.page_id {
                    if t != p.id && (l.explicit || p.should_highlight_links) {
                        expect.entry(t).or_default().push(p.id);
                    }
                }
            }
        }
        for p in v.pages() {
            let mut want = expect.remove(&p.id).unwrap_or_default();
            want.sort();
            want.dedup();
            let mut got: Vec<Uuid> = v.backlinks_for(p.id).iter().map(|r| r.id).collect();
            got.sort();
            assert_eq!(got, want, "{label}: backlinks of {}", p.display_name);
        }
    };
    check(&v, "initial");

    // body edit
    let mut p = v.page(ids[5]).unwrap().clone();
    p.body_md = format!(
        "Totally different. Mentions {} and [[{}]].",
        topic(40),
        topic(41)
    );
    v.save_page(p).unwrap();
    check(&v, "after body edit");
    // rename (changes the matcher)
    let mut p = v.page(ids[40]).unwrap().clone();
    p.display_name = "Renamed Thing".into();
    p.aliases = vec!["Totally Different".into()];
    v.save_page(p).unwrap();
    check(&v, "after rename + alias");
    // opt out of auto-link
    v.set_page_no_autolink(ids[41], true).unwrap();
    check(&v, "after no_autolink");
    // unlink a word on a page
    v.unlink_word_on_page(ids[6], &topic(2)).unwrap();
    check(&v, "after unlink word");
    // delete
    v.delete_page(ids[42]).unwrap();
    check(&v, "after delete");
    // new page
    v.create_page("Fresh Page", &format!("links to {}", topic(7)))
        .unwrap();
    check(&v, "after create");
    // matcher used by find_links reflects renames too
    let hits = v.find_links("about Renamed Thing today", None);
    assert!(hits.iter().any(|l| l.page_id == Some(ids[40])));
    // lock/unlock rebuilds from disk
    let path = v.path().to_path_buf();
    v.lock();
    let v2 = Vault::open(&path, "correct horse battery").unwrap();
    check(&v2, "after reopen");
}
