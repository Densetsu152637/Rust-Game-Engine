//! Mounting installed Workshop items as content roots.

use std::collections::BTreeSet;

use engine_project::content_roots::{ContentRoots, RootRevision};

use super::{UgcEvent, UgcRaw, UgcService};
use crate::types::WorkshopItemId;

/// What [`WorkshopContent`] did with a Workshop item.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WorkshopContentEvent {
    /// The item folder was mounted as `@workshop-<id>/...`.
    Mounted {
        /// The item.
        item: WorkshopItemId,
        /// Revision of the content root.
        revision: RootRevision,
    },
    /// An updated item folder replaced the previous mount.
    Replaced {
        /// The item.
        item: WorkshopItemId,
        /// Revision of the new content root.
        revision: RootRevision,
    },
    /// The mount was removed. `reason` is `None` for a completed unsubscribe; otherwise the
    /// item is no longer subscribed, or an update failed validation and the stale mount was
    /// dropped instead of serving the old version against the new files.
    Unmounted {
        /// The item.
        item: WorkshopItemId,
        /// Why it was removed.
        reason: Option<String>,
    },
    /// The item folder was not mounted (it failed validation); the game carries on.
    Skipped {
        /// The item.
        item: WorkshopItemId,
        /// Why it was not mounted.
        reason: String,
    },
}

/// Mounts installed Workshop items as read-only content roots.
///
/// Feed it the events of [`UgcService::poll`]: a finished download mounts (or replaces) the
/// item as mount `workshop-<id>`, an unsubscribe removes it, and an item whose folder fails
/// validation is skipped and reported. At startup call [`WorkshopContent::mount_subscribed`].
/// Item content is other players' data: it is mounted under the content-root rules (leaf
/// kinds only, no links, confined below the folder Steam installs items into).
#[must_use]
pub struct WorkshopContent {
    roots: ContentRoots,
    mounted: BTreeSet<WorkshopItemId>,
}

impl WorkshopContent {
    /// Mounts into `roots` (usually `project.content_roots`).
    pub fn new(roots: ContentRoots) -> Self {
        Self {
            roots,
            mounted: BTreeSet::new(),
        }
    }

    /// The mount name of an item.
    pub fn mount_name(item: WorkshopItemId) -> String {
        format!("workshop-{}", item.0)
    }

    /// The full asset id of `id` inside an item's content root.
    pub fn asset_id(item: WorkshopItemId, id: &str) -> String {
        format!("@{}/{id}", Self::mount_name(item))
    }

    /// Mounts every subscribed item that Steam reports installed, after dropping mounts of
    /// items that are no longer subscribed (see [`WorkshopContent::reconcile`]).
    pub fn mount_subscribed(&mut self, ugc: &UgcService) -> Vec<WorkshopContentEvent> {
        let mut out = self.reconcile(ugc);
        let items = ugc.subscribed().unwrap_or_default();
        out.extend(items.into_iter().filter_map(|item| self.mount(ugc, item)));
        out
    }

    /// Unmounts items that are mounted but no longer subscribed, so an unsubscribe made
    /// outside the game (the Steam client, another machine) is picked up. Call it
    /// occasionally, for instance at startup or when the game regains focus. It does
    /// nothing when Steam cannot list the subscriptions. A successful but transiently
    /// empty list unmounts every item; the next [`mount_subscribed`](Self::mount_subscribed)
    /// remounts the installed ones.
    pub fn reconcile(&mut self, ugc: &UgcService) -> Vec<WorkshopContentEvent> {
        let Ok(subscribed) = ugc.subscribed() else {
            return Vec::new();
        };
        let gone: Vec<_> = self
            .mounted
            .iter()
            .copied()
            .filter(|item| !subscribed.contains(item))
            .collect();
        gone.into_iter()
            .map(|item| {
                self.mounted.remove(&item);
                self.roots.unregister(&Self::mount_name(item));
                WorkshopContentEvent::Unmounted {
                    item,
                    reason: Some("the item is no longer subscribed".into()),
                }
            })
            .collect()
    }

    /// Reacts to the events of one [`UgcService::poll`].
    pub fn process(&mut self, ugc: &UgcService, events: &[UgcEvent]) -> Vec<WorkshopContentEvent> {
        let mut out = Vec::new();
        for event in events {
            match event {
                UgcEvent::Reply(UgcRaw::Downloaded {
                    item,
                    result: Ok(()),
                }) => out.extend(self.mount(ugc, *item)),
                UgcEvent::Reply(UgcRaw::Subscription {
                    item,
                    subscribed: false,
                    result: Ok(()),
                    ..
                }) => {
                    self.mounted.remove(item);
                    if self.roots.unregister(&Self::mount_name(*item)) {
                        out.push(WorkshopContentEvent::Unmounted {
                            item: *item,
                            reason: None,
                        });
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn mount(&mut self, ugc: &UgcService, item: WorkshopItemId) -> Option<WorkshopContentEvent> {
        let info = ugc.installed(item).ok()??;
        // An update is still downloading: keep the mounted version until it finishes.
        if info.needs_update && self.mounted.contains(&item) {
            return None;
        }
        // A folder that fails validation is skipped; if the item was mounted, its stale mount
        // is dropped too so the old manifest is never served against the new files.
        let skipped = |this: &mut Self, reason: String| {
            if this.mounted.remove(&item) {
                this.roots.unregister(&Self::mount_name(item));
                return Some(WorkshopContentEvent::Unmounted {
                    item,
                    reason: Some(format!("the updated item failed validation: {reason}")),
                });
            }
            Some(WorkshopContentEvent::Skipped { item, reason })
        };
        let Some(parent) = info.path.parent() else {
            return skipped(self, "the install folder has no parent".into());
        };
        match self
            .roots
            .register(&Self::mount_name(item), &info.path, parent)
        {
            Ok(revision) => {
                let replaced = !self.mounted.insert(item);
                Some(if replaced {
                    WorkshopContentEvent::Replaced { item, revision }
                } else {
                    WorkshopContentEvent::Mounted { item, revision }
                })
            }
            Err(error) => {
                let reason = error
                    .diagnostics
                    .first()
                    .map(|d| format!("{}: {}", d.code, d.message))
                    .unwrap_or_else(|| "registration failed".into());
                skipped(self, reason)
            }
        }
    }
}
