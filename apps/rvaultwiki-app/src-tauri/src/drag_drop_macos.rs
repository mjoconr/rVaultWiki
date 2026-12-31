//! macOS: accept image drops that don't carry file paths.
//!
//! Tauri's drag-drop handler takes every drop on the web view and reports the
//! file paths on the drag pasteboard. Finder puts paths there, but the
//! floating screenshot thumbnail, Photos, Mail, Messages and similar apps put
//! *file promises* there instead (the file is only written when dropped), and
//! Safari and Chrome put image data or the image's web address there. Those
//! drops arrived with an empty path list and were ignored.
//!
//! This wraps the web view's `performDragOperation:`. When a drop has no file
//! paths, it reads the promises, image data or address from the drag
//! pasteboard, saves the result in a temporary folder, and sends the paths to
//! the page as a normal `tauri://drag-drop` event, so the picture still goes
//! through the usual shrinking and videos over 20 MB still get the link
//! dialog. Drops that do have file paths are left to Tauri unchanged.
//!
//! Only the web view class's own method is wrapped, and only once. If the
//! class or method can't be found, nothing changes.

use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{msg_send, sel};
use objc2_app_kit::{NSFilePromiseReceiver, NSPasteboard};
use objc2_foundation::{
    NSArray, NSData, NSDictionary, NSError, NSOperationQueue, NSPoint, NSRect, NSString,
    NSURLResponse, NSURLSession, NSURL,
};
use tauri::{AppHandle, Emitter, Manager};

use crate::drop_payload as dp;

static APP: OnceLock<AppHandle> = OnceLock::new();
static ORIGINAL_PERFORM: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static COUNTER: AtomicU64 = AtomicU64::new(0);

type PerformFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> Bool;

/// Largest promised file or image data accepted (videos over 20 MB are still
/// passed on so the page can offer them as a link).
const MAX_DROP_BYTES: u64 = 1024 * 1024 * 1024;
/// Temporary drop folders older than this are removed on the next drop.
const KEEP_TEMP: Duration = Duration::from_secs(6 * 60 * 60);
/// Give up waiting for a promised file after this long.
const PROMISE_TIMEOUT: Duration = Duration::from_secs(60);

pub fn install(app: &AppHandle) {
    let _ = APP.set(app.clone());
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let _ = window.with_webview(|webview| {
        let view = webview.inner() as *mut AnyObject;
        if view.is_null() {
            return;
        }
        unsafe { install_on_view(view) };
    });
}

unsafe fn install_on_view(view: *mut AnyObject) {
    unsafe {
        let cls: *const AnyClass = msg_send![view, class];
        if cls.is_null() {
            return;
        }
        let selector = sel!(performDragOperation:);
        let method = objc2::ffi::class_getInstanceMethod(cls, selector);
        if method.is_null() {
            return;
        }
        if ORIGINAL_PERFORM.load(Ordering::SeqCst).is_null() {
            let Some(original) = objc2::ffi::method_getImplementation(method) else {
                return;
            };
            ORIGINAL_PERFORM.store(original as *mut std::ffi::c_void, Ordering::SeqCst);
            let imp: Imp = std::mem::transmute(perform_drag_operation as PerformFn);
            objc2::ffi::method_setImplementation(method, imp);
        }
        register_drop_types(view);
    }
}

/// Make sure drags of file promises, pictures and web addresses are accepted.
unsafe fn register_drop_types(view: *mut AnyObject) {
    unsafe {
        let mut types: Vec<Retained<NSString>> =
            NSFilePromiseReceiver::readableDraggedTypes().to_vec();
        for t in [
            "public.file-url",
            "NSFilenamesPboardType",
            "public.png",
            "public.tiff",
            "public.jpeg",
            "public.url",
            "public.utf8-plain-text",
            "public.html",
            "Apple URL pasteboard type",
        ] {
            types.push(NSString::from_str(t));
        }
        let existing: Option<Retained<NSArray<NSString>>> = msg_send![view, registeredDraggedTypes];
        if let Some(existing) = existing {
            for t in existing.to_vec() {
                if !types.iter().any(|x| x.to_string() == t.to_string()) {
                    types.push(t);
                }
            }
        }
        let refs: Vec<&NSString> = types.iter().map(|t| &**t).collect();
        let array = NSArray::from_slice(&refs);
        let _: () = msg_send![view, registerForDraggedTypes: &*array];
    }
}

unsafe extern "C-unwind" fn perform_drag_operation(
    this: *mut AnyObject,
    cmd: Sel,
    info: *mut AnyObject,
) -> Bool {
    let original = ORIGINAL_PERFORM.load(Ordering::SeqCst);
    let result = if original.is_null() {
        Bool::NO
    } else {
        let f: PerformFn = unsafe { std::mem::transmute(original) };
        unsafe { f(this, cmd, info) }
    };
    // Never let a problem here break ordinary drops.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        handle_drop(this, info);
    }));
    result
}

unsafe fn pasteboard_types(pb: &NSPasteboard) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(items) = pb.pasteboardItems() {
        for item in items.to_vec() {
            for t in item.types().to_vec() {
                let s = t.to_string();
                if !out.contains(&s) {
                    out.push(s);
                }
            }
        }
    }
    if let Some(types) = pb.types() {
        for t in types.to_vec() {
            let s = t.to_string();
            if !out.contains(&s) {
                out.push(s);
            }
        }
    }
    out
}

/// File paths on the drag pasteboard that point at files or folders that
/// exist now. A promised-file URL can look like a file URL before anything
/// has been written, so a path that doesn't exist is not treated as a file.
unsafe fn existing_file_paths(pb: &NSPasteboard) -> Vec<PathBuf> {
    let mut out = Vec::new();
    unsafe {
        let classes = NSArray::from_slice(&[objc2::class!(NSURL)]);
        if let Some(items) = pb.readObjectsForClasses_options(&classes, None) {
            for item in items.to_vec() {
                let url: *const NSURL = Retained::as_ptr(&item) as *const NSURL;
                if (*url).isFileURL() {
                    if let Some(path) = (*url).path() {
                        let path = PathBuf::from(path.to_string());
                        if path.exists() && !out.contains(&path) {
                            out.push(path);
                        }
                    }
                }
            }
        }
        if out.is_empty() {
            if let Some(list) = pb.propertyListForType(&NSString::from_str("NSFilenamesPboardType"))
            {
                if let Ok(arr) = list.downcast::<NSArray>() {
                    for item in arr.to_vec() {
                        if let Ok(name) = item.downcast::<NSString>() {
                            let path = PathBuf::from(name.to_string());
                            if path.exists() && !out.contains(&path) {
                                out.push(path);
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

unsafe fn string_for_type(pb: &NSPasteboard, ty: &str) -> Option<String> {
    pb.stringForType(&NSString::from_str(ty))
        .map(|s| s.to_string())
}

unsafe fn data_for_type(pb: &NSPasteboard, ty: &str) -> Option<Vec<u8>> {
    if let Some(d) = pb.dataForType(&NSString::from_str(ty)) {
        return Some(d.to_vec());
    }
    // Some sources put the data on the item rather than the pasteboard.
    if let Some(items) = pb.pasteboardItems() {
        for item in items.to_vec() {
            if let Some(d) = item.dataForType(&NSString::from_str(ty)) {
                return Some(d.to_vec());
            }
        }
    }
    None
}

fn temp_root() -> PathBuf {
    std::env::temp_dir().join("rvaultwiki-drops")
}

fn new_drop_dir() -> Option<PathBuf> {
    let root = temp_root();
    clean_old_dirs(&root);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = root.join(format!("{}-{}", std::process::id(), n));
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

fn clean_old_dirs(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .map(|age| age > KEEP_TEMP)
            .unwrap_or(false);
        if old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// A path in `dir` that doesn't clash with an existing file.
fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    for i in 2..1000 {
        let c = dir.join(format!("{stem} {i}{ext}"));
        if !c.exists() {
            return c;
        }
    }
    dir.join(format!(
        "{stem}-{}{ext}",
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ))
}

#[derive(serde::Serialize, Clone, Copy)]
struct Position {
    x: f64,
    y: f64,
}

#[derive(serde::Serialize, Clone)]
struct DropPayload {
    paths: Vec<String>,
    position: Position,
}

fn emit_paths(paths: Vec<PathBuf>, position: Position) {
    if paths.is_empty() {
        return;
    }
    let Some(app) = APP.get() else {
        return;
    };
    let app = app.clone();
    let payload = DropPayload {
        paths: paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
        position,
    };
    dlog(&format!(
        "sending {} file(s) to the page at {:.0},{:.0}",
        payload.paths.len(),
        position.x,
        position.y
    ));
    // Promise callbacks and downloads finish on background queues; deliver the
    // drop to the page from the main thread, like Tauri's own drop events.
    let sender = app.clone();
    let result = app.run_on_main_thread(move || {
        if let Err(e) = sender.emit_to("main", "tauri://drag-drop", payload) {
            dlog(&format!("could not send the drop to the page: {e}"));
        }
    });
    if let Err(e) = result {
        dlog(&format!(
            "could not reach the main thread for the drop: {e}"
        ));
    }
}

unsafe fn handle_drop(view: *mut AnyObject, info: *mut AnyObject) {
    unsafe {
        if info.is_null() {
            return;
        }
        let pb: Retained<NSPasteboard> = msg_send![info, draggingPasteboard];
        let file_paths = existing_file_paths(&pb);
        let location: NSPoint = msg_send![info, draggingLocation];
        let frame: NSRect = msg_send![view, frame];
        // Same coordinates the web view reports for Finder drops.
        let position = Position {
            x: location.x,
            y: frame.size.height - location.y,
        };

        let types = pasteboard_types(&pb);
        dlog(&format!(
            "drop without file paths; types: {}",
            types.join(", ")
        ));

        // 1. File promises (screenshot thumbnail, Photos, Mail, Messages…).
        //    Checked before file paths: Photos and similar apps can put both on
        //    the pasteboard, and the promise is the full exported picture.
        let classes = NSArray::from_slice(&[objc2::class!(NSFilePromiseReceiver)]);
        let receivers: Vec<Retained<NSFilePromiseReceiver>> = pb
            .readObjectsForClasses_options(&classes, None)
            .map(|items| {
                items
                    .to_vec()
                    .into_iter()
                    .filter_map(|o| o.downcast::<NSFilePromiseReceiver>().ok())
                    .collect()
            })
            .unwrap_or_default();
        dlog(&format!(
            "file promise receivers: {}; existing file paths: {}",
            receivers.len(),
            file_paths.len()
        ));
        if !receivers.is_empty() {
            if let Some(dir) = new_drop_dir() {
                receive_promises(receivers, dir, pb.clone(), types, position, file_paths);
                return;
            }
        }

        // A drop with real file paths was already handled by Tauri.
        if !file_paths.is_empty() {
            dlog("drop with file paths: left to the normal Finder handling");
            return;
        }

        // 2. Image data on the pasteboard (browser image drags often carry it).
        if let Some(path) = save_image_data(&pb, &types) {
            emit_paths(vec![path], position);
            return;
        }

        // 3. A web address of a picture (Safari / Chrome image drags).
        if let Some(url) = image_url(&pb, &types) {
            fetch_url(url, position);
        }
    }
}

unsafe fn image_url(pb: &NSPasteboard, types: &[String]) -> Option<String> {
    unsafe {
        let uri_list = if types.iter().any(|t| t == "text/uri-list") {
            data_for_type(pb, "text/uri-list").map(|d| String::from_utf8_lossy(&d).into_owned())
        } else {
            None
        };
        let url = string_for_type(pb, "public.url");
        let html = string_for_type(pb, "public.html");
        let text = string_for_type(pb, "public.utf8-plain-text");
        dp::pick_image_url(
            uri_list.as_deref(),
            url.as_deref(),
            html.as_deref(),
            text.as_deref(),
        )
    }
}

unsafe fn save_image_data(pb: &NSPasteboard, types: &[String]) -> Option<PathBuf> {
    unsafe {
        let (ty, ext) = dp::best_image_type(types.iter().map(String::as_str))?;
        let mut bytes = data_for_type(pb, ty)?;
        if bytes.is_empty() || bytes.len() as u64 > MAX_DROP_BYTES {
            return None;
        }
        let mut ext = ext;
        if ext == "tiff" {
            // TIFF can be large; PNG keeps screenshots and transparency intact.
            if let Some(png) = tiff_to_png(&bytes) {
                bytes = png;
                ext = "png";
            }
        }
        let dir = new_drop_dir()?;
        let path = dir.join(dp::default_image_name(ext));
        std::fs::write(&path, &bytes).ok()?;
        Some(path)
    }
}

fn tiff_to_png(bytes: &[u8]) -> Option<Vec<u8>> {
    use objc2::AnyThread;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
    unsafe {
        let data = NSData::with_bytes(bytes);
        let rep = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &data)?;
        let props = NSDictionary::new();
        let png = rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props)?;
        Some(png.to_vec())
    }
}

fn receive_promises(
    receivers: Vec<Retained<NSFilePromiseReceiver>>,
    dir: PathBuf,
    pb: Retained<NSPasteboard>,
    types: Vec<String>,
    position: Position,
    fallback_paths: Vec<PathBuf>,
) {
    // AppKit objects stay on this thread's side; the work is driven by callbacks.
    let state = Arc::new(PromiseState {
        dir: dir.clone(),
        paths: Mutex::new(Vec::new()),
        callbacks: Mutex::new(0),
        finished: Mutex::new(false),
        pb: SendPb(pb),
        types,
        position,
        fallback_paths,
        _receivers: SendReceivers(receivers.clone()),
    });

    let queue = NSOperationQueue::new();
    let dest = NSURL::fileURLWithPath(&NSString::from_str(&dir.to_string_lossy()));
    let options: Retained<NSDictionary<AnyObject, AnyObject>> = NSDictionary::new();
    for receiver in &receivers {
        let st = state.clone();
        let block = RcBlock::new(move |url: NonNull<NSURL>, error: *mut NSError| {
            let path = if error.is_null() {
                unsafe { url.as_ref().path() }.map(|p| PathBuf::from(p.to_string()))
            } else {
                None
            };
            st.one_done(path);
        });
        unsafe {
            receiver.receivePromisedFilesAtDestination_options_operationQueue_reader(
                &dest, &options, &queue, &block,
            );
        }
    }

    // Watch the drop folder until the written files settle, or until the
    // timeout (Photos can take several seconds to export an iCloud original).
    std::thread::spawn(move || state.watch());
}

struct SendPb(Retained<NSPasteboard>);
unsafe impl Send for SendPb {}
unsafe impl Sync for SendPb {}
#[allow(dead_code)]
struct SendReceivers(Vec<Retained<NSFilePromiseReceiver>>);
unsafe impl Send for SendReceivers {}
unsafe impl Sync for SendReceivers {}

struct PromiseState {
    dir: PathBuf,
    paths: Mutex<Vec<PathBuf>>,
    callbacks: Mutex<usize>,
    finished: Mutex<bool>,
    pb: SendPb,
    types: Vec<String>,
    position: Position,
    fallback_paths: Vec<PathBuf>,
    _receivers: SendReceivers,
}

impl PromiseState {
    fn one_done(&self, path: Option<PathBuf>) {
        // The reported URL is not always the written file (it can be the
        // folder, or the file can be in a subfolder), so the folder is
        // scanned when the drop is finished. Keep a reported file too.
        let reported_file = path.as_ref().map(|p| p.is_file()).unwrap_or(false);
        if let Some(p) = path {
            if reported_file {
                self.paths.lock().unwrap().push(p);
            }
        }
        let n = {
            let mut c = self.callbacks.lock().unwrap();
            *c += 1;
            *c
        };
        dlog(&format!(
            "promise callback {n}: reported {}",
            if reported_file { "a file" } else { "no file" }
        ));
    }
}

/// How a promise drop should end, decided from what has been written so far.
#[derive(Debug, PartialEq, Eq)]
enum PromiseProgress {
    /// Keep waiting.
    Wait,
    /// Files are written and unchanged for the quiet period: attach them.
    Ready,
    /// Nothing arrived before the timeout.
    TimedOut,
}

/// Decide whether to finish a promise drop. files is how many files are in
/// the drop folder now, stable_for how long that set has been unchanged, and
/// elapsed how long ago the drop happened. A source can call back once per
/// file, or report the folder, so the count of callbacks is not used; the
/// files themselves are. Exports from iCloud can take several seconds, so the
/// wait lasts up to timeout.
fn promise_progress(
    files: usize,
    stable_for: Duration,
    elapsed: Duration,
    quiet: Duration,
    timeout: Duration,
) -> PromiseProgress {
    if files > 0 && stable_for >= quiet {
        PromiseProgress::Ready
    } else if elapsed >= timeout {
        PromiseProgress::TimedOut
    } else {
        PromiseProgress::Wait
    }
}

const PROMISE_POLL: Duration = Duration::from_millis(250);
const PROMISE_QUIET: Duration = Duration::from_millis(1000);

impl PromiseState {
    fn watch(self: Arc<Self>) {
        let started = std::time::Instant::now();
        let mut last: Vec<(PathBuf, u64)> = Vec::new();
        let mut stable_since = started;
        loop {
            std::thread::sleep(PROMISE_POLL);
            if *self.finished.lock().unwrap() {
                return;
            }
            let mut now: Vec<(PathBuf, u64)> = crate::drop_collect::files_in_drop_dir(&self.dir)
                .into_iter()
                .map(|p| {
                    let len = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                    (p, len)
                })
                .collect();
            for p in self.paths.lock().unwrap().iter() {
                if let Ok(m) = std::fs::metadata(p) {
                    if m.is_file() && !now.iter().any(|(q, _)| q == p) {
                        now.push((p.clone(), m.len()));
                    }
                }
            }
            let t = std::time::Instant::now();
            if now != last {
                last = now;
                stable_since = t;
            }
            match promise_progress(
                last.len(),
                t.duration_since(stable_since),
                t.duration_since(started),
                PROMISE_QUIET,
                PROMISE_TIMEOUT,
            ) {
                PromiseProgress::Wait => {}
                PromiseProgress::Ready => {
                    self.finish(false);
                    return;
                }
                PromiseProgress::TimedOut => {
                    self.finish(true);
                    return;
                }
            }
        }
    }

    fn finish(&self, timed_out: bool) {
        {
            let mut f = self.finished.lock().unwrap();
            if *f {
                return;
            }
            *f = true;
        }
        let mut paths = std::mem::take(&mut *self.paths.lock().unwrap());
        // Also take whatever the promises wrote into the drop folder, including
        // files written into a subfolder or reported as the folder itself.
        for p in crate::drop_collect::files_in_drop_dir(&self.dir) {
            if !paths.contains(&p) {
                paths.push(p);
            }
        }
        paths.retain(|p| {
            std::fs::metadata(p)
                .map(|m| m.is_file() && m.len() <= MAX_DROP_BYTES)
                .unwrap_or(false)
        });
        let paths: Vec<PathBuf> = paths
            .into_iter()
            .map(|p| crate::drop_collect::fix_image_extension(&p))
            .collect();
        dlog(&format!(
            "promise finished: timed_out={} callbacks={} files={} [{}]",
            timed_out,
            *self.callbacks.lock().unwrap(),
            paths.len(),
            paths
                .iter()
                .map(|p| p
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("?")
                    .to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ));
        if paths.is_empty() {
            // The promise gave nothing: use a file path, image data or an
            // address if the drag had one. The drop folder is left for the
            // usual clean-up, in case the source is still writing into it.
            if !self.fallback_paths.is_empty() {
                emit_paths(self.fallback_paths.clone(), self.position);
                return;
            }
            let fallback = unsafe { save_image_data(&self.pb.0, &self.types) };
            if let Some(p) = fallback {
                emit_paths(vec![p], self.position);
                return;
            }
            if let Some(url) = unsafe { image_url(&self.pb.0, &self.types) } {
                fetch_url(url, self.position);
            }
            return;
        }
        emit_paths(paths, self.position);
    }
}

fn fetch_url(url: String, position: Position) {
    if url.to_ascii_lowercase().starts_with("data:") {
        if let Some((ext, bytes)) = dp::decode_data_url(&url) {
            if let Some(dir) = new_drop_dir() {
                let path = dir.join(dp::default_image_name(ext));
                if std::fs::write(&path, bytes).is_ok() {
                    emit_paths(vec![path], position);
                }
            }
        }
        return;
    }
    let Some(nsurl) = NSURL::URLWithString(&NSString::from_str(&url)) else {
        return;
    };
    let scheme = nsurl
        .scheme()
        .map(|s| s.to_string().to_ascii_lowercase())
        .unwrap_or_default();
    if scheme != "http" && scheme != "https" {
        return;
    }
    let block = RcBlock::new(
        move |data: *mut NSData, response: *mut NSURLResponse, error: *mut NSError| {
            if !error.is_null() || data.is_null() {
                return;
            }
            let bytes = unsafe { (*data).to_vec() };
            if bytes.is_empty() || bytes.len() as u64 > dp_max_download() {
                return;
            }
            let mime = if response.is_null() {
                String::new()
            } else {
                unsafe { (*response).MIMEType() }
                    .map(|m| m.to_string())
                    .unwrap_or_default()
            };
            let ext = dp::sniff_extension(&bytes).or_else(|| dp::extension_for_mime(&mime));
            let Some(ext) = ext else {
                return;
            };
            let Some(dir) = new_drop_dir() else {
                return;
            };
            let name = dp::download_file_name(&url, ext);
            let name = match name.rsplit_once('.') {
                Some(_)
                    if dp::extension_for_mime(&mime).is_some()
                        || dp::sniff_extension(&bytes).is_some() =>
                {
                    // Keep the site's name but make sure the extension matches the bytes.
                    let stem = name
                        .rsplit_once('.')
                        .map(|(s, _)| s.to_string())
                        .unwrap_or(name.clone());
                    if dp::sniff_extension(&bytes).is_some() {
                        format!("{stem}.{ext}")
                    } else {
                        name
                    }
                }
                _ => name,
            };
            let path = unique_path(
                &dir,
                &dp::safe_file_name(&name, &dp::default_image_name(ext)),
            );
            if std::fs::write(&path, bytes).is_ok() {
                emit_paths(vec![path], position);
            }
        },
    );
    unsafe {
        let session = NSURLSession::sharedSession();
        let task = session.dataTaskWithURL_completionHandler(&nsurl, &block);
        task.resume();
    }
}

fn dp_max_download() -> u64 {
    200 * 1024 * 1024
}

/// Debug log for manual testing. Written only when the app runs from a folder
/// named `rvw-dd-test`, so normal installs never write it.
fn dlog(message: &str) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe
        .ancestors()
        .find(|p| p.file_name().and_then(|n| n.to_str()) == Some("rvw-dd-test"))
    else {
        return;
    };
    use std::io::Write as _;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("drop-log.txt"))
    {
        let secs = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "{secs} {message}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUIET: Duration = Duration::from_millis(1000);
    const TIMEOUT: Duration = Duration::from_secs(60);

    #[test]
    fn waits_while_nothing_is_written() {
        assert_eq!(
            promise_progress(
                0,
                Duration::from_secs(5),
                Duration::from_secs(5),
                QUIET,
                TIMEOUT
            ),
            PromiseProgress::Wait
        );
    }

    #[test]
    fn waits_for_a_slow_icloud_export() {
        assert_eq!(
            promise_progress(
                0,
                Duration::from_secs(30),
                Duration::from_secs(30),
                QUIET,
                TIMEOUT
            ),
            PromiseProgress::Wait
        );
    }

    #[test]
    fn waits_while_the_file_is_still_growing() {
        assert_eq!(
            promise_progress(
                1,
                Duration::from_millis(300),
                Duration::from_secs(2),
                QUIET,
                TIMEOUT
            ),
            PromiseProgress::Wait
        );
    }

    #[test]
    fn finishes_when_written_files_settle() {
        assert_eq!(
            promise_progress(
                1,
                Duration::from_millis(1000),
                Duration::from_secs(4),
                QUIET,
                TIMEOUT
            ),
            PromiseProgress::Ready
        );
    }

    #[test]
    fn gives_up_after_the_timeout() {
        assert_eq!(
            promise_progress(
                0,
                Duration::from_secs(60),
                Duration::from_secs(60),
                QUIET,
                TIMEOUT
            ),
            PromiseProgress::TimedOut
        );
        assert_eq!(
            promise_progress(
                1,
                Duration::from_millis(100),
                Duration::from_secs(61),
                QUIET,
                TIMEOUT
            ),
            PromiseProgress::TimedOut
        );
    }
}
