//! Recent playback activity, in memory, for the web UI (design.md §8):
//! what's speaking now, the queue, and History. Each item records who sent
//! it, where it went and how it ended.
//!
//! Activity is kept for a window (24 hours by default). Spoken text shows
//! while an item is live; once it ends, the text is kept only when "Keep
//! what was said" is on (off by default).

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, Ordering},
    },
};

use time::OffsetDateTime;
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::playback::{LifecycleEvent, Namespace, PlaybackState};

/// The most items kept, whatever the window.
const MAXIMUM_ITEMS: usize = 1_000;
pub const DEFAULT_RETENTION_SECONDS: i64 = 24 * 60 * 60;

/// Who sent an item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentRef {
    /// An agent token, by ID; its current name is looked up when shown.
    Token(i64),
    /// No token (a guest, or a local stdio client): the name its MCP client
    /// reports about itself, if any.
    Client(Option<Arc<str>>),
}

/// What kind of sound an item is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityKind {
    Speech,
    Cue,
    Audio,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityItem {
    pub id: Uuid,
    pub namespace: Namespace,
    pub agent: AgentRef,
    pub kind: ActivityKind,
    /// Speech text, or a cue's ID. See the module docs for when it's kept.
    pub text: Option<String>,
    pub devices: Vec<String>,
    /// The tag the agent asked for, if it asked by tag.
    pub tag: Option<String>,
    pub state: PlaybackState,
    pub error: Option<String>,
    /// Unix seconds.
    pub created_at: i64,
    pub ended_at: Option<i64>,
}

/// The activity log and its change feed.
#[derive(Clone)]
pub struct Activity {
    items: Arc<Mutex<VecDeque<ActivityItem>>>,
    changes: broadcast::Sender<Uuid>,
    keep_text: Arc<AtomicBool>,
    retention: Arc<AtomicI64>,
}

impl Default for Activity {
    fn default() -> Self {
        let (changes, _) = broadcast::channel(256);
        Self {
            items: Arc::default(),
            changes,
            keep_text: Arc::default(),
            retention: Arc::new(AtomicI64::new(DEFAULT_RETENTION_SECONDS)),
        }
    }
}

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

impl Activity {
    /// Follow the playback actor's lifecycle events, if a runtime is there
    /// to run the follower on.
    pub fn follow(&self, mut events: broadcast::Receiver<LifecycleEvent>) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let activity = self.clone();
        runtime.spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) => activity.update(&event),
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::debug!(skipped, "activity missed lifecycle events");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    pub fn record(&self, item: ActivityItem) {
        let id = item.id;
        {
            let mut items = self.lock();
            items.push_back(item);
            self.prune(&mut items);
        }
        let _ = self.changes.send(id);
    }

    /// An accepted item that playback then refused: drop it.
    pub fn forget(&self, id: Uuid) {
        self.lock().retain(|item| item.id != id);
        let _ = self.changes.send(id);
    }

    fn update(&self, event: &LifecycleEvent) {
        {
            let keep_text = self.keep_text.load(Ordering::Relaxed);
            let mut items = self.lock();
            let Some(item) = items.iter_mut().find(|item| item.id == event.playback_id) else {
                return;
            };
            item.state = event.state;
            item.error.clone_from(&event.error);
            if event.state.is_terminal() {
                item.ended_at = Some(now());
                if !keep_text && item.kind == ActivityKind::Speech {
                    item.text = None;
                }
            }
        }
        let _ = self.changes.send(event.playback_id);
    }

    /// Newest first, within a namespace (`None`: every namespace).
    pub fn recent(&self, namespace: Option<Namespace>, limit: usize) -> Vec<ActivityItem> {
        let mut items = self.lock();
        self.prune(&mut items);
        items
            .iter()
            .rev()
            .filter(|item| namespace.is_none_or(|namespace| item.namespace == namespace))
            .take(limit)
            .cloned()
            .collect()
    }

    /// Items not yet ended, oldest first: what's speaking, then the queue.
    pub fn live(&self, namespace: Option<Namespace>) -> Vec<ActivityItem> {
        self.lock()
            .iter()
            .filter(|item| !item.state.is_terminal())
            .filter(|item| namespace.is_none_or(|namespace| item.namespace == namespace))
            .cloned()
            .collect()
    }

    /// Item IDs as they change.
    pub fn subscribe(&self) -> broadcast::Receiver<Uuid> {
        self.changes.subscribe()
    }

    pub fn keep_text(&self) -> bool {
        self.keep_text.load(Ordering::Relaxed)
    }

    /// Turning it off forgets the text already kept.
    pub fn set_keep_text(&self, keep: bool) {
        self.keep_text.store(keep, Ordering::Relaxed);
        if !keep {
            for item in self.lock().iter_mut() {
                if item.state.is_terminal() && item.kind == ActivityKind::Speech {
                    item.text = None;
                }
            }
        }
    }

    pub fn retention_seconds(&self) -> i64 {
        self.retention.load(Ordering::Relaxed)
    }

    pub fn set_retention_seconds(&self, seconds: i64) {
        self.retention.store(seconds.max(60), Ordering::Relaxed);
        let mut items = self.lock();
        self.prune(&mut items);
    }

    fn prune(&self, items: &mut VecDeque<ActivityItem>) {
        let cutoff = now() - self.retention.load(Ordering::Relaxed);
        while items.len() > MAXIMUM_ITEMS
            || items
                .front()
                .is_some_and(|item| item.state.is_terminal() && item.created_at < cutoff)
        {
            items.pop_front();
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<ActivityItem>> {
        self.items
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(text: &str) -> ActivityItem {
        ActivityItem {
            id: Uuid::new_v4(),
            namespace: Namespace::Local,
            agent: AgentRef::Client(Some("claude-code".into())),
            kind: ActivityKind::Speech,
            text: Some(text.into()),
            devices: vec!["phone".into()],
            tag: None,
            state: PlaybackState::Accepted,
            error: None,
            created_at: now(),
            ended_at: None,
        }
    }

    fn event(id: Uuid, state: PlaybackState) -> LifecycleEvent {
        LifecycleEvent {
            playback_id: id,
            state,
            error: None,
        }
    }

    #[test]
    fn text_shows_while_live_and_is_kept_only_when_asked() {
        let activity = Activity::default();
        let mut changes = activity.subscribe();
        let first = item("Build finished");
        activity.record(first.clone());
        assert_eq!(changes.try_recv().unwrap(), first.id);
        activity.update(&event(first.id, PlaybackState::Playing));
        assert_eq!(
            activity.live(None)[0].text.as_deref(),
            Some("Build finished")
        );
        activity.update(&event(first.id, PlaybackState::Completed));
        assert!(activity.live(None).is_empty());
        let ended = &activity.recent(None, 10)[0];
        assert_eq!(ended.state, PlaybackState::Completed);
        assert!(ended.text.is_none() && ended.ended_at.is_some());

        activity.set_keep_text(true);
        let second = item("Tests passed");
        activity.record(second.clone());
        activity.update(&event(second.id, PlaybackState::Completed));
        assert_eq!(
            activity.recent(None, 1)[0].text.as_deref(),
            Some("Tests passed")
        );
        activity.set_keep_text(false);
        assert!(activity.recent(None, 1)[0].text.is_none(), "forgotten");
    }

    #[test]
    fn workspaces_see_their_own_items_and_old_ones_expire() {
        let activity = Activity::default();
        let mut mine = item("mine");
        mine.namespace = Namespace::Workspace(1);
        activity.record(mine);
        activity.record(item("local"));
        assert_eq!(activity.recent(Some(Namespace::Workspace(1)), 10).len(), 1);
        assert_eq!(activity.recent(None, 10).len(), 2);

        let mut old = item("old");
        old.created_at = now() - DEFAULT_RETENTION_SECONDS - 10;
        old.state = PlaybackState::Completed;
        let activity = Activity::default();
        activity.record(old);
        assert!(activity.recent(None, 10).is_empty());
    }
}
