//! Steam Workshop (user generated content).
//!
//! [`UgcService`] is the game-facing handle. Steam's Workshop calls are asynchronous, so
//! requests return a [`RequestId`] at once and the outcome arrives from
//! [`UgcService::poll`] as [`UgcEvent`]s, in whatever order Steam finishes them. The raw,
//! backend-facing surface is the defaulted `ugc_*` methods on `SteamBackend` plus
//! [`UgcRaw`]; a backend reports finished requests through `ugc_poll`, and the service adds
//! the progress events it derives from `ugc_update_progress` / `ugc_download_progress`.
//!
//! Uploading (`submit_item`) publishes content on the Steam Workshop. Nothing in this
//! crate's automated tests does it; see `docs/steam.md` for the manual procedure.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use bevy_ecs::prelude::Resource;

use crate::error::{SteamError, SteamResult};
use crate::session::SteamSession;
use crate::types::{InstalledItem, SteamEvent, SteamId, SteamStatus, WorkshopItemId};

mod content;

pub use content::{WorkshopContent, WorkshopContentEvent};

/// Most ids one by-id query may name (Steam's page size).
pub const MAX_QUERY_IDS: usize = 50;
/// Concurrent submissions or downloads the service tracks.
pub const MAX_TRACKED: usize = 64;
// Steam's limits (steamworks-sys `k_cchPublishedDocumentTitleMax` = 129,
// `k_cchPublishedDocumentDescriptionMax` = 8000, `..ChangeDescriptionMax` = 8000 and
// `k_cchTagListMax` = 1025), each counting the terminating NUL.
const MAX_TITLE_BYTES: usize = 128;
const MAX_DESCRIPTION_BYTES: usize = 7999;
const MAX_TAGS: usize = 100;
const MAX_TAG_BYTES: usize = 255;
/// The comma-joined tag list, without the NUL.
const MAX_TAG_LIST_BYTES: usize = 1024;
const MAX_NOTE_BYTES: usize = 7999;
/// How long a submission or download may stay tracked without Steam answering.
const DEFAULT_TRACKING_TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);

/// Identifies one asynchronous request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RequestId(pub u64);

/// Who can see a Workshop item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemVisibility {
    /// Visible to everyone.
    Public,
    /// Visible to the owner's friends.
    FriendsOnly,
    /// Visible to the owner only.
    Private,
    /// Visible to anyone with the link, not listed.
    Unlisted,
}

/// A change to a Workshop item; unset fields are left as they are.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemUpdate {
    /// New title, 1 to 128 bytes.
    pub title: Option<String>,
    /// New description, at most 7999 bytes.
    pub description: Option<String>,
    /// New visibility.
    pub visibility: Option<ItemVisibility>,
    /// Replaces all tags.
    pub tags: Option<Vec<String>>,
    /// Folder uploaded as the item content.
    pub content_folder: Option<PathBuf>,
    /// Preview image file.
    pub preview: Option<PathBuf>,
    /// Note attached to this submission.
    pub change_note: Option<String>,
}

impl ItemUpdate {
    /// An update that changes nothing.
    ///
    /// ```
    /// use engine_steam::{ItemUpdate, ItemVisibility};
    ///
    /// let update = ItemUpdate::new()
    ///     .title("Castle pack")
    ///     .visibility(ItemVisibility::Private);
    /// assert_eq!(update.title.as_deref(), Some("Castle pack"));
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
    /// Sets the title.
    #[must_use]
    pub fn title(mut self, title: &str) -> Self {
        self.title = Some(title.to_owned());
        self
    }
    /// Sets the description.
    #[must_use]
    pub fn description(mut self, description: &str) -> Self {
        self.description = Some(description.to_owned());
        self
    }
    /// Sets the visibility.
    #[must_use]
    pub fn visibility(mut self, visibility: ItemVisibility) -> Self {
        self.visibility = Some(visibility);
        self
    }
    /// Replaces all tags.
    #[must_use]
    pub fn tags(mut self, tags: &[&str]) -> Self {
        self.tags = Some(tags.iter().map(|t| (*t).to_owned()).collect());
        self
    }
    /// Sets the folder to upload.
    #[must_use]
    pub fn content_folder(mut self, folder: impl Into<PathBuf>) -> Self {
        self.content_folder = Some(folder.into());
        self
    }
    /// Sets the preview image file.
    #[must_use]
    pub fn preview(mut self, file: impl Into<PathBuf>) -> Self {
        self.preview = Some(file.into());
        self
    }
    /// Sets the change note.
    #[must_use]
    pub fn change_note(mut self, note: &str) -> Self {
        self.change_note = Some(note.to_owned());
        self
    }

    fn validate(&self) -> SteamResult<()> {
        let bad = |what: &str| Err(SteamError::Rejected(what.to_owned()));
        let text = |s: &str| !s.contains('\0');
        if let Some(title) = &self.title
            && (title.is_empty() || title.len() > MAX_TITLE_BYTES || !text(title))
        {
            return bad("a title needs 1..=128 bytes and no NUL");
        }
        if let Some(d) = &self.description
            && (d.len() > MAX_DESCRIPTION_BYTES || !text(d))
        {
            return bad("a description holds at most 7999 bytes and no NUL");
        }
        if let Some(note) = &self.change_note
            && (note.len() > MAX_NOTE_BYTES || !text(note))
        {
            return bad("a change note holds at most 7999 bytes and no NUL");
        }
        if let Some(tags) = &self.tags {
            if tags.len() > MAX_TAGS {
                return bad("at most 100 tags");
            }
            if tags
                .iter()
                .any(|t| t.is_empty() || t.len() > MAX_TAG_BYTES || t.contains([',', '\0']))
            {
                return bad("a tag needs 1..=255 bytes without commas or NUL");
            }
            let joined = tags.iter().map(String::len).sum::<usize>() + tags.len().saturating_sub(1);
            if joined > MAX_TAG_LIST_BYTES {
                return bad("the tags together (with separators) hold at most 1024 bytes");
            }
        }
        if let Some(folder) = &self.content_folder
            && !folder.is_dir()
        {
            return bad("the content folder does not exist");
        }
        if let Some(file) = &self.preview
            && !file.is_file()
        {
            return bad("the preview file does not exist");
        }
        for path in [&self.content_folder, &self.preview].into_iter().flatten() {
            if path.to_str().is_none_or(|p| p.contains('\0')) {
                return bad("paths must be UTF-8 without NUL");
            }
        }
        Ok(())
    }
}

/// Which phase of a submission Steam is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateStage {
    /// Steam reports no valid stage.
    Invalid,
    /// Preparing the item configuration.
    PreparingConfig,
    /// Reading and preparing the content.
    PreparingContent,
    /// Uploading the content.
    UploadingContent,
    /// Uploading the preview image.
    UploadingPreview,
    /// Committing the changes.
    CommittingChanges,
}

/// Progress of a submission: `done` of `total` bytes in the current stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateProgress {
    /// Current stage.
    pub stage: UpdateStage,
    /// Bytes done in this stage.
    pub done: u64,
    /// Bytes in this stage.
    pub total: u64,
}

/// A Workshop item as reported by a query.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkshopItem {
    /// Item id.
    pub id: WorkshopItemId,
    /// Title.
    pub title: String,
    /// Description.
    pub description: String,
    /// Publishing user.
    pub owner: SteamId,
    /// Who can see it.
    pub visibility: ItemVisibility,
    /// Tags.
    pub tags: Vec<String>,
    /// Creation time in Unix seconds.
    pub time_created: u32,
    /// Last update time in Unix seconds.
    pub time_updated: u32,
    /// Content size in bytes.
    pub file_size: u32,
    /// Up votes.
    pub votes_up: u32,
    /// Down votes.
    pub votes_down: u32,
    /// Number of subscribers.
    pub subscriptions: u64,
    /// Whether Steam banned the item.
    pub banned: bool,
}

/// Ordering of a public query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicSort {
    /// By votes.
    MostVoted,
    /// By publication date.
    Newest,
    /// By unique subscriptions.
    MostSubscribed,
    /// By recent trend.
    Trending,
    /// Needs [`PublicQuery::search`].
    TextSearch,
}

/// A basic query of the app's public Workshop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicQuery {
    /// Result ordering.
    pub sort: PublicSort,
    /// Search text, at most 255 bytes.
    pub search: Option<String>,
    /// Items must carry every one of these tags.
    pub required_tags: Vec<String>,
    /// 1-based page; Steam returns up to 50 items per page.
    pub page: u32,
}

impl Default for PublicQuery {
    fn default() -> Self {
        Self {
            sort: PublicSort::MostVoted,
            search: None,
            required_tags: Vec::new(),
            page: 1,
        }
    }
}

/// What a query asks the backend for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UgcQuery {
    /// The named items.
    ById(Vec<WorkshopItemId>),
    /// A search of the public Workshop.
    Public(PublicQuery),
}

/// One page of query results.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct QueryPage {
    /// Items on this page.
    pub items: Vec<WorkshopItem>,
    /// Matches across all pages.
    pub total: u32,
}

/// Local state of an item.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ItemState {
    /// The user is subscribed.
    pub subscribed: bool,
    /// Content is on disk.
    pub installed: bool,
    /// A newer version is available.
    pub needs_update: bool,
    /// A download is running.
    pub downloading: bool,
    /// A download is queued.
    pub download_pending: bool,
}

/// A finished request, as a backend reports it.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum UgcRaw {
    /// `(item, user must accept the Workshop legal agreement)`.
    Created {
        /// The request answered.
        request: RequestId,
        /// `(item, legal agreement needed)`, or the failure message.
        result: Result<(WorkshopItemId, bool), String>,
    },
    /// A submission finished.
    Submitted {
        /// The request answered.
        request: RequestId,
        /// `(item, legal agreement needed)`, or the failure message.
        result: Result<(WorkshopItemId, bool), String>,
    },
    /// A subscribe or unsubscribe finished.
    Subscription {
        /// The request answered.
        request: RequestId,
        /// The item.
        item: WorkshopItemId,
        /// `true` for a subscribe request, `false` for an unsubscribe.
        subscribed: bool,
        /// Success, or the failure message.
        result: Result<(), String>,
    },
    /// A query finished.
    Queried {
        /// The request answered.
        request: RequestId,
        /// The page, or the failure message.
        result: Result<QueryPage, String>,
    },
    /// Steam finished (or failed) downloading an item.
    Downloaded {
        /// The item.
        item: WorkshopItemId,
        /// Success, or the failure message.
        result: Result<(), String>,
    },
}

/// Something the Workshop service reports from [`UgcService::poll`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum UgcEvent {
    /// A request finished.
    Reply(UgcRaw),
    /// A submission moved to a new stage or byte count.
    UpdateProgress {
        /// The submission.
        request: RequestId,
        /// The item being submitted.
        item: WorkshopItemId,
        /// Stage and bytes.
        progress: UpdateProgress,
    },
    /// A download moved forward (bytes).
    DownloadProgress {
        /// The item downloading.
        item: WorkshopItemId,
        /// Bytes downloaded.
        done: u64,
        /// Bytes to download.
        total: u64,
    },
}

/// Game-facing Workshop handle.
#[must_use]
#[derive(Resource)]
pub struct UgcService {
    session: SteamSession,
    submits: BTreeMap<RequestId, (WorkshopItemId, Option<UpdateProgress>, Instant)>,
    downloads: BTreeMap<WorkshopItemId, (Option<(u64, u64)>, Instant)>,
    /// Items whose install was announced from their state; swallows the late callback.
    retired: BTreeSet<WorkshopItemId>,
    timeout: Duration,
}

impl UgcService {
    /// A service over a ready session.
    ///
    /// # Errors
    ///
    /// [`SteamError::Unavailable`] when the session is not ready.
    pub fn new(session: SteamSession) -> SteamResult<Self> {
        match session.status() {
            SteamStatus::Ready { .. } => Ok(Self {
                session,
                submits: BTreeMap::new(),
                downloads: BTreeMap::new(),
                retired: BTreeSet::new(),
                timeout: DEFAULT_TRACKING_TIMEOUT,
            }),
            other => Err(SteamError::Unavailable(
                other
                    .unavailable_reason()
                    .unwrap_or(crate::UnavailableReason::NotRunning),
            )),
        }
    }

    /// How long a submission or download may stay unanswered before it ends with an error.
    pub fn set_tracking_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// Creates an empty (private) Workshop item for this app. Reply: [`UgcRaw::Created`].
    /// The item is invisible to others until a submission makes it public.
    ///
    /// # Errors
    ///
    /// Those of [`crate::SteamBackend::ugc_create_item`].
    pub fn create_item(&mut self) -> SteamResult<RequestId> {
        self.session.with_backend(|b| b.ugc_create_item())
    }

    /// Updates an existing item and uploads it. **This publishes to the Steam Workshop**
    /// (according to the item's visibility); only call it from a deliberate, manual flow.
    /// Progress arrives as [`UgcEvent::UpdateProgress`], the result as [`UgcRaw::Submitted`].
    ///
    /// # Errors
    ///
    /// [`SteamError::Rejected`] for an update over Steam's limits or with missing paths, or
    /// with too many submissions in flight; then those of
    /// [`crate::SteamBackend::ugc_submit_item`].
    pub fn submit_item(
        &mut self,
        item: WorkshopItemId,
        update: &ItemUpdate,
    ) -> SteamResult<RequestId> {
        update.validate()?;
        if self.submits.len() >= MAX_TRACKED {
            return Err(SteamError::Rejected(
                "too many submissions in flight".into(),
            ));
        }
        let request = self
            .session
            .with_backend(|b| b.ugc_submit_item(item, update))?;
        self.submits.insert(request, (item, None, Instant::now()));
        Ok(request)
    }

    /// Subscribes to an item. Reply: [`UgcRaw::Subscription`].
    ///
    /// # Errors
    ///
    /// Those of [`crate::SteamBackend::ugc_subscribe`].
    pub fn subscribe(&mut self, item: WorkshopItemId) -> SteamResult<RequestId> {
        self.session.with_backend(|b| b.ugc_subscribe(item, true))
    }

    /// Unsubscribes from an item. Reply: [`UgcRaw::Subscription`].
    ///
    /// # Errors
    ///
    /// Those of [`crate::SteamBackend::ugc_subscribe`].
    pub fn unsubscribe(&mut self, item: WorkshopItemId) -> SteamResult<RequestId> {
        self.session.with_backend(|b| b.ugc_subscribe(item, false))
    }

    /// Queries the given items (at most [`MAX_QUERY_IDS`]). Reply: [`UgcRaw::Queried`].
    ///
    /// # Errors
    ///
    /// [`SteamError::Rejected`] for no ids or more than [`MAX_QUERY_IDS`]; then those of
    /// [`crate::SteamBackend::ugc_query`].
    pub fn query_items(&mut self, ids: &[WorkshopItemId]) -> SteamResult<RequestId> {
        if ids.is_empty() || ids.len() > MAX_QUERY_IDS {
            return Err(SteamError::Rejected(format!(
                "a by-id query needs 1..={MAX_QUERY_IDS} ids"
            )));
        }
        self.session
            .with_backend(|b| b.ugc_query(&UgcQuery::ById(ids.to_vec())))
    }

    /// Queries the player's subscribed items (the first [`MAX_QUERY_IDS`]). When there are
    /// none, the reply is an empty page delivered by the next `poll`.
    ///
    /// # Errors
    ///
    /// Those of [`Self::subscribed`] and [`crate::SteamBackend::ugc_query`].
    pub fn query_subscribed(&mut self) -> SteamResult<RequestId> {
        let mut ids = self.subscribed()?;
        ids.truncate(MAX_QUERY_IDS);
        // An empty list is answered with an empty page, without asking Steam.
        self.session
            .with_backend(|b| b.ugc_query(&UgcQuery::ById(ids)))
    }

    /// Queries the app's public Workshop.
    ///
    /// # Errors
    ///
    /// [`SteamError::Rejected`] for page 0, an over-long or NUL search, bad or too many tags,
    /// or a text search without text; then those of [`crate::SteamBackend::ugc_query`].
    pub fn query_public(&mut self, query: &PublicQuery) -> SteamResult<RequestId> {
        let search_ok = query
            .search
            .as_ref()
            .is_none_or(|s| s.len() <= 255 && !s.contains('\0'));
        if query.page == 0
            || !search_ok
            || query.required_tags.len() > MAX_TAGS
            || query
                .required_tags
                .iter()
                .any(|t| t.is_empty() || t.len() > MAX_TAG_BYTES || t.contains('\0'))
            || (query.sort == PublicSort::TextSearch && query.search.is_none())
        {
            return Err(SteamError::Rejected("invalid public query".into()));
        }
        self.session
            .with_backend(|b| b.ugc_query(&UgcQuery::Public(query.clone())))
    }

    /// Ids of the subscribed items.
    ///
    /// # Errors
    ///
    /// Those of [`crate::SteamBackend::subscribed_items`].
    pub fn subscribed(&self) -> SteamResult<Vec<WorkshopItemId>> {
        self.session.with_backend(|b| b.subscribed_items())
    }

    /// Install details of an item, or `None` when it is not subscribed or not installed.
    ///
    /// # Errors
    ///
    /// Those of [`crate::SteamBackend::installed_item`].
    pub fn installed(&self, item: WorkshopItemId) -> SteamResult<Option<InstalledItem>> {
        self.session.with_backend(|b| b.installed_item(item))
    }

    /// Local state of an item.
    ///
    /// # Errors
    ///
    /// Those of [`crate::SteamBackend::ugc_item_state`].
    pub fn item_state(&self, item: WorkshopItemId) -> SteamResult<ItemState> {
        self.session.with_backend(|b| b.ugc_item_state(item))
    }

    /// Asks Steam to download (or update) a subscribed item. Progress arrives as
    /// [`UgcEvent::DownloadProgress`], completion as [`UgcRaw::Downloaded`] (and a
    /// `SteamEvent::WorkshopItemInstalled` from the session on success).
    ///
    /// # Errors
    ///
    /// [`SteamError::Rejected`] with too many downloads in flight; then those of
    /// [`crate::SteamBackend::ugc_download`].
    pub fn download_item(&mut self, item: WorkshopItemId, high_priority: bool) -> SteamResult<()> {
        if self.downloads.len() >= MAX_TRACKED && !self.downloads.contains_key(&item) {
            return Err(SteamError::Rejected("too many downloads in flight".into()));
        }
        self.session
            .with_backend(|b| b.ugc_download(item, high_priority))?;
        // A new download supersedes an earlier state-based retirement: the callback that
        // may follow belongs to this one and must announce the install.
        self.retired.remove(&item);
        self.downloads.entry(item).or_insert((None, Instant::now()));
        Ok(())
    }

    /// Collects finished requests and progress changes. Call once per tick, after the
    /// session pumped Steam callbacks.
    ///
    /// A tracked download also ends when Steam reports the item installed, up to date and
    /// no longer downloading (Steam sends no callback for an already current item), and a
    /// submission or download that Steam has not answered within the tracking timeout
    /// (default two hours) ends with an error reply, so nothing is tracked forever.
    pub fn poll(&mut self) -> Vec<UgcEvent> {
        let mut events = Vec::new();
        let mut installed = Vec::new();
        {
            let mut state = self.session.lock();
            let backend = state.backend.as_mut();
            let raws = backend.ugc_poll();
            let mut timed_out = Vec::new();
            for (request, (item, last, started)) in &mut self.submits {
                if raws.iter().any(
                    |r| matches!(r, UgcRaw::Submitted { request: done, .. } if done == request),
                ) {
                    continue;
                }
                if started.elapsed() >= self.timeout {
                    timed_out.push(*request);
                    continue;
                }
                if let Some(progress) = backend.ugc_update_progress(*request)
                    && *last != Some(progress)
                {
                    *last = Some(progress);
                    events.push(UgcEvent::UpdateProgress {
                        request: *request,
                        item: *item,
                        progress,
                    });
                }
            }
            for request in timed_out {
                self.submits.remove(&request);
                backend.ugc_forget_update(request);
                events.push(UgcEvent::Reply(UgcRaw::Submitted {
                    request,
                    result: Err("Steam did not answer the submission in time".into()),
                }));
            }
            let mut finished = Vec::new();
            for (item, (last, started)) in &mut self.downloads {
                if raws
                    .iter()
                    .any(|r| matches!(r, UgcRaw::Downloaded { item: done, .. } if done == item))
                {
                    continue;
                }
                let state_now = backend.ugc_item_state(*item).ok();
                if let Some(s) = state_now
                    && s.installed
                    && !s.needs_update
                    && !s.downloading
                    && !s.download_pending
                {
                    finished.push((*item, Ok(())));
                } else if started.elapsed() >= self.timeout {
                    finished.push((
                        *item,
                        Err("Steam did not finish the download in time".into()),
                    ));
                } else if let Some(now) = backend.ugc_download_progress(*item)
                    && *last != Some(now)
                {
                    *last = Some(now);
                    events.push(UgcEvent::DownloadProgress {
                        item: *item,
                        done: now.0,
                        total: now.1,
                    });
                }
            }
            for (item, result) in finished {
                self.downloads.remove(&item);
                if result.is_ok() {
                    installed.push(item);
                    if self.retired.len() >= MAX_TRACKED {
                        self.retired.clear();
                    }
                    // A callback for the same download may still arrive; do not announce
                    // the install twice.
                    self.retired.insert(item);
                }
                events.push(UgcEvent::Reply(UgcRaw::Downloaded { item, result }));
            }
            for raw in raws {
                match &raw {
                    UgcRaw::Submitted { request, .. } => {
                        self.submits.remove(request);
                    }
                    UgcRaw::Downloaded { item, result } => {
                        self.downloads.remove(item);
                        if result.is_ok() && !self.retired.remove(item) {
                            installed.push(*item);
                        }
                    }
                    _ => {}
                }
                events.push(UgcEvent::Reply(raw));
            }
            state
                .pending
                .extend(installed.into_iter().map(SteamEvent::WorkshopItemInstalled));
        }
        events
    }
}
