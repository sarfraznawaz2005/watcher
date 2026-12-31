//! Builds diffs off the UI thread. Only the newest request matters.

use crate::diff::{self, Doc, DocKind, Hunk};
use crate::engine::{Content, Msg, Outbox, abs, load};
use crate::git::Blobs;
use crate::store::Store;
use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};

pub struct Request {
    pub id: u64,
    pub path: String,
    pub old_path: String,
    pub base: Content,
    pub target: Content,
    /// What was on screen before, to work out which lines are new.
    pub prev_doc: Option<Arc<Doc>>,
    /// Or, when jumping to a file, its content before the latest edit.
    pub prev: Option<Content>,
    pub ignore_ws: bool,
}

pub struct Loaded {
    pub id: u64,
    pub old: Arc<Doc>,
    pub new: Arc<Doc>,
    pub hunks: Vec<Hunk>,
    /// Changes since the previous version of the new side.
    pub fresh: Vec<Hunk>,
    pub error: Option<String>,
}

pub fn start(root: PathBuf, store: Arc<Mutex<Store>>, out: Outbox) -> Sender<Request> {
    let (tx, rx) = channel::<Request>();
    std::thread::spawn(move || {
        while let Ok(mut r) = rx.recv() {
            while let Ok(newer) = rx.try_recv() {
                r = newer;
            }
            let mut blobs = Blobs::new(&root);
            let mut error = None;
            let mut doc = |c: &Content, path: &str| -> Doc {
                if let Content::Work(p) = c {
                    let meta = std::fs::metadata(abs(&root, p));
                    match meta {
                        Ok(m) if m.is_dir() => return Doc::empty(DocKind::Directory, 0),
                        Ok(m) if m.len() > diff::MAX_TEXT => return Doc::empty(DocKind::TooLarge, m.len()),
                        Err(_) => return Doc::empty(DocKind::Missing, 0),
                        _ => {}
                    }
                }
                if *c == Content::None {
                    return Doc::empty(DocKind::Missing, 0);
                }
                let mut bytes = load(&root, &mut blobs, &store, c);
                // The writer may hold the file a little longer than usual.
                for _ in 0..8 {
                    if bytes.is_ok() || !matches!(c, Content::Work(_)) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(150));
                    bytes = load(&root, &mut blobs, &store, c);
                }
                match bytes {
                    Ok(b) => Doc::new(b, path),
                    Err(e) => {
                        error = Some(e);
                        Doc::empty(DocKind::Missing, 0)
                    }
                }
            };
            let old = doc(&r.base, &r.old_path);
            let new = if r.base == r.target { None } else { Some(doc(&r.target, &r.path)) };
            let prev = r.prev.as_ref().map(|p| Arc::new(doc(p, &r.path))).or(r.prev_doc);
            drop(blobs);
            let old = Arc::new(old);
            let new = new.map_or_else(|| old.clone(), Arc::new);
            let hunks = if Arc::ptr_eq(&old, &new) { vec![] } else { diff::compute(&old.text, &new.text, r.ignore_ws) };
            let fresh = prev.map_or(vec![], |p| diff::compute(&p.text, &new.text, false));
            out.send(Msg::Diff(Box::new(Loaded { id: r.id, old, new, hunks, fresh, error })));
        }
    });
    tx
}
