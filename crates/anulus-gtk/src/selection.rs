use gtk4::glib;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};

type RootSelectionEntry = (glib::WeakRef<glib::Object>, glib::WeakRef<gtk4::Label>);

thread_local! {
    static ACTIVE_BY_ROOT: RefCell<Vec<RootSelectionEntry>> = const { RefCell::new(Vec::new()) };
    static TRACKED_ROOTS: RefCell<Vec<glib::WeakRef<gtk4::Root>>> = const { RefCell::new(Vec::new()) };
    static CONNECTED_CLIPBOARDS: RefCell<Vec<glib::WeakRef<glib::Object>>> = const { RefCell::new(Vec::new()) };
    static UPDATING: Cell<bool> = const { Cell::new(false) };
}

struct ReentryGuard;

impl ReentryGuard {
    fn enter() -> Option<Self> {
        UPDATING.with(|flag| {
            if flag.get() {
                None
            } else {
                flag.set(true);
                Some(Self)
            }
        })
    }
}

impl Drop for ReentryGuard {
    fn drop(&mut self) {
        UPDATING.with(|flag| flag.set(false));
    }
}

pub(crate) fn register_active_for_root(
    root_obj: &glib::Object,
    label: &gtk4::Label,
) -> Option<gtk4::Label> {
    ACTIVE_BY_ROOT.with(|cell| {
        let mut entries = cell.borrow_mut();
        entries.retain(|(root_ref, label_ref)| {
            root_ref.upgrade().is_some() && label_ref.upgrade().is_some()
        });
        if let Some((_, active_ref)) = entries
            .iter_mut()
            .find(|(root_ref, _)| root_ref.upgrade().as_ref() == Some(root_obj))
        {
            let previous = active_ref.upgrade();
            if previous.as_ref() == Some(label) {
                return None;
            }
            *active_ref = label.downgrade();
            previous
        } else {
            entries.push((root_obj.downgrade(), label.downgrade()));
            None
        }
    })
}

fn clear_active_if_matches(label: &gtk4::Label) {
    ACTIVE_BY_ROOT.with(|cell| {
        let mut entries = cell.borrow_mut();
        entries.retain(|(root_ref, label_ref)| {
            let Some(_root) = root_ref.upgrade() else {
                return false;
            };
            let Some(active) = label_ref.upgrade() else {
                return false;
            };
            &active != label
        });
    });
}

fn on_selection_changed(label: &gtk4::Label) {
    let Some(_guard) = ReentryGuard::enter() else {
        return;
    };
    let has_selection = label
        .selection_bounds()
        .is_some_and(|(start, end)| start != end);
    if !has_selection {
        return;
    }
    let Some(root) = label.root() else {
        return;
    };
    let root_obj: glib::Object = root.upcast();
    if let Some(previous) = register_active_for_root(&root_obj, label) {
        previous.select_region(0, 0);
    }
}

fn track_root(root: &gtk4::Root) {
    let root_obj: &glib::Object = root.upcast_ref();
    TRACKED_ROOTS.with(|cell| {
        let mut roots = cell.borrow_mut();
        roots.retain(|weak| weak.upgrade().is_some());
        if !roots.iter().any(|weak| {
            weak.upgrade()
                .is_some_and(|r| r.upcast_ref::<glib::Object>() == root_obj)
        }) {
            roots.push(root.downgrade());
        }
    });
}

fn sync_focused_selections() {
    let roots: Vec<gtk4::Root> = TRACKED_ROOTS.with(|cell| {
        let mut roots = cell.borrow_mut();
        roots.retain(|weak| weak.upgrade().is_some());
        roots.iter().filter_map(glib::WeakRef::upgrade).collect()
    });
    for root in roots {
        let Some(focused) = gtk4::prelude::RootExt::focus(&root) else {
            continue;
        };
        let Some(label) = focused.downcast_ref::<gtk4::Label>() else {
            continue;
        };
        if label.is_selectable() {
            on_selection_changed(label);
        }
    }
}

fn ensure_clipboard_listener(label: &gtk4::Label) {
    let clipboard = label.primary_clipboard();
    let clip_obj: glib::Object = clipboard.clone().upcast();
    let already_connected = CONNECTED_CLIPBOARDS.with(|cell| {
        let mut boards = cell.borrow_mut();
        boards.retain(|weak| weak.upgrade().is_some());
        if boards
            .iter()
            .any(|weak| weak.upgrade().as_ref() == Some(&clip_obj))
        {
            true
        } else {
            boards.push(clip_obj.downgrade());
            false
        }
    });
    if !already_connected {
        clipboard.connect_changed(|_| {
            sync_focused_selections();
        });
    }
}

/// Enables read-only text selection on a `GtkLabel` with O(1) single-window mutual exclusion.
/// Only the single currently active label per `GtkRoot` is tracked (zero global label registry
/// and zero linear scan over mounted labels on selection or clipboard changes).
pub(crate) fn enable_exclusive_selection(label: &gtk4::Label) {
    label.set_selectable(true);
    ensure_clipboard_listener(label);
    if let Some(root) = label.root() {
        track_root(&root);
    }
    label.connect_notify_local(Some("root"), |lbl, _| {
        if let Some(root) = lbl.root() {
            track_root(&root);
        }
    });
    label.connect_notify_local(Some("has-focus"), |lbl, _| {
        if lbl.has_focus() {
            on_selection_changed(lbl);
        }
    });
    label.connect_destroy(|lbl| {
        clear_active_if_matches(lbl);
    });
}

#[cfg(test)]
pub(crate) fn active_label_for_root(root: &gtk4::Root) -> Option<gtk4::Label> {
    let root_obj: glib::Object = root.clone().upcast();
    ACTIVE_BY_ROOT.with(|cell| {
        cell.borrow().iter().find_map(|(root_ref, label_ref)| {
            (root_ref.upgrade().as_ref() == Some(&root_obj)).then(|| label_ref.upgrade())?
        })
    })
}

#[cfg(test)]
pub(crate) fn tracked_root_count() -> usize {
    ACTIVE_BY_ROOT.with(|cell| cell.borrow().len())
}
