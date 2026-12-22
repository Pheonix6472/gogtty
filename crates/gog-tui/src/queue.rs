//! Download queue. One entry runs at a time and survives a restart.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use gog_core::Error;
use gog_core::db::Db;
use gog_core::download::{Outcome, Progress};
use gog_core::install::{Action, Installer, Task};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::msg::{Download, DownloadState, QueueOp};

const KEY: &str = "queue";

struct Item {
    task: Task,
    state: DownloadState,
    progress: Arc<Progress>,
    speed: u64,
    cancel: CancellationToken,
    /// Delete partial files once the job has stopped.
    discard: bool,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    task: Task,
    paused: bool,
}

pub struct Queue {
    items: Mutex<Vec<Item>>,
    wake: Notify,
    db: Db,
}

fn new_item(task: Task, state: DownloadState) -> Item {
    Item {
        task,
        state,
        progress: Arc::default(),
        speed: 0,
        cancel: CancellationToken::new(),
        discard: false,
    }
}

impl Queue {
    pub fn load(db: Db) -> Self {
        let saved: Vec<Saved> = db.get(KEY).ok().flatten().unwrap_or_default();
        let items = saved
            .into_iter()
            .map(|s| {
                let state = if s.paused { DownloadState::Paused } else { DownloadState::Queued };
                new_item(s.task, state)
            })
            .collect();
        Self { items: Mutex::new(items), wake: Notify::new(), db }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Item>> {
        self.items.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn save(&self, items: &[Item]) {
        let saved: Vec<Saved> = items
            .iter()
            .filter(|i| {
                !i.discard && !matches!(i.state, DownloadState::Done(_) | DownloadState::Failed(_))
            })
            .map(|i| Saved { task: i.task.clone(), paused: i.state == DownloadState::Paused })
            .collect();
        if let Err(e) = self.db.set(KEY, &saved) {
            tracing::warn!("cannot save the queue: {e}");
        }
    }

    pub fn view(&self) -> Vec<Download> {
        self.lock()
            .iter()
            .map(|i| Download {
                task: i.task.clone(),
                state: i.state.clone(),
                done: i.progress.done.load(Relaxed),
                total: i.progress.total.load(Relaxed),
                speed: i.speed,
            })
            .collect()
    }

    /// Whether files of the game are being changed right now.
    pub fn is_running(&self, id: &str) -> bool {
        self.lock().iter().any(|i| i.task.game_id == id && i.state == DownloadState::Running)
    }

    /// False if the game is waiting or running already.
    pub fn add(&self, task: Task) -> bool {
        let mut items = self.lock();
        if let Some(old) = items.iter().position(|i| i.task.game_id == task.game_id) {
            match items[old].state {
                DownloadState::Done(_) | DownloadState::Failed(_) => {
                    items.remove(old);
                }
                _ => return false,
            }
        }
        items.push(new_item(task, DownloadState::Queued));
        self.save(&items);
        self.wake.notify_one();
        true
    }

    /// Returns a task whose partial files have to be deleted now.
    pub fn apply(&self, id: &str, op: QueueOp) -> Option<Task> {
        let mut items = self.lock();
        let at = items.iter().position(|i| i.task.game_id == id)?;
        let mut leftover = None;
        match op {
            QueueOp::Pause => {
                if matches!(items[at].state, DownloadState::Running | DownloadState::Queued) {
                    items[at].cancel.cancel();
                    items[at].state = DownloadState::Paused;
                }
            }
            QueueOp::Resume => {
                let task = items[at].task.clone();
                if items[at].state != DownloadState::Running {
                    items[at] = new_item(task, DownloadState::Queued);
                }
            }
            QueueOp::First => {
                // The running entry goes back to the queue behind this one.
                for i in items.iter_mut().filter(|i| i.state == DownloadState::Running) {
                    i.cancel.cancel();
                    i.state = DownloadState::Queued;
                }
                let task = items.remove(at).task;
                items.insert(0, new_item(task, DownloadState::Queued));
            }
            QueueOp::Cancel => {
                items[at].cancel.cancel();
                if items[at].state == DownloadState::Running {
                    items[at].discard = true;
                } else {
                    leftover = Some(items.remove(at).task);
                }
            }
            QueueOp::Clear => {
                if items[at].state != DownloadState::Running {
                    items.remove(at);
                }
            }
        }
        self.save(&items);
        self.wake.notify_one();
        leftover
    }

    /// Work through the queue forever. `changed` runs after every change and
    /// regularly during a download, `finished` after an entry succeeded.
    pub async fn work(
        &self,
        installer: Installer,
        connections: impl Fn() -> usize,
        changed: impl Fn(),
        finished: impl Fn(&Task),
    ) {
        loop {
            let next = {
                let mut items = self.lock();
                items.iter_mut().find(|i| i.state == DownloadState::Queued).map(|i| {
                    i.state = DownloadState::Running;
                    i.cancel = CancellationToken::new();
                    i.progress = Arc::default();
                    (i.task.clone(), i.progress.clone(), i.cancel.clone())
                })
            };
            changed();
            let Some((task, progress, cancel)) = next else {
                self.wake.notified().await;
                continue;
            };
            let result = {
                let job = installer.run(&task, connections(), progress.clone(), cancel.clone());
                tokio::pin!(job);
                let mut tick = tokio::time::interval(Duration::from_millis(500));
                let mut before = 0;
                loop {
                    tokio::select! {
                        r = &mut job => break r,
                        _ = tick.tick() => {
                            let now = progress.network.load(Relaxed);
                            self.sample(&cancel, (now - before) * 2);
                            before = now;
                            changed();
                        }
                    }
                }
            };
            self.settle(&installer, &task, &progress, result, &finished);
        }
    }

    fn sample(&self, cancel: &CancellationToken, speed: u64) {
        if cancel.is_cancelled() {
            return;
        }
        for i in self.lock().iter_mut().filter(|i| i.state == DownloadState::Running) {
            // Smooth the value, chunks arrive in bursts.
            i.speed = if i.speed == 0 { speed } else { (i.speed * 3 + speed) / 4 };
        }
    }

    fn settle(
        &self,
        installer: &Installer,
        task: &Task,
        progress: &Arc<Progress>,
        result: gog_core::Result<Outcome>,
        finished: &impl Fn(&Task),
    ) {
        let mut items = self.lock();
        // The entry may have been replaced while the job was stopping.
        let at = items.iter().position(|i| Arc::ptr_eq(&i.progress, progress));
        let Some(at) = at else { return };
        items[at].speed = 0;
        if items[at].discard {
            items.remove(at);
            self.save(&items);
            drop(items);
            if let Err(e) = installer.discard(task) {
                tracing::warn!("cannot remove partial files: {e}");
            }
            return;
        }
        match result {
            Ok(outcome) => {
                items[at].state = DownloadState::Done(summary(&task.action, &outcome));
                self.save(&items);
                drop(items);
                finished(task);
            }
            // Pausing already set the new state.
            Err(Error::Cancelled) => {}
            Err(e) => {
                tracing::warn!("{} {}: {e}", task.action.label(), task.game_id);
                items[at].state = DownloadState::Failed(e.to_string());
                self.save(&items);
            }
        }
    }
}

fn summary(action: &Action, outcome: &Outcome) -> String {
    match (action, outcome.written) {
        (Action::Install, _) => "Installed".into(),
        (Action::Update, _) => "Updated".into(),
        (Action::Verify, 0) => "All files are fine".into(),
        (Action::Verify, 1) => "Repaired 1 file".into(),
        (Action::Verify, n) => format!("Repaired {n} files"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gog_core::models::Platform;

    fn task(id: &str) -> Task {
        Task {
            game_id: id.into(),
            title: id.into(),
            action: Action::Install,
            platform: Platform::Linux,
            language: "en-US".into(),
            library: "/nowhere".into(),
        }
    }

    #[test]
    fn survives_restart() {
        let db = Db::in_memory().unwrap();
        let q = Queue::load(db.clone());
        assert!(q.add(task("a")) && q.add(task("b")) && q.add(task("c")));
        assert!(!q.add(task("a")), "no duplicates");
        q.apply("a", QueueOp::Pause);
        q.apply("c", QueueOp::First);
        assert_eq!(q.apply("b", QueueOp::Cancel).unwrap().game_id, "b");
        let states: Vec<_> =
            Queue::load(db).view().into_iter().map(|d| (d.task.game_id, d.state)).collect();
        assert_eq!(
            states,
            [("c".into(), DownloadState::Queued), ("a".into(), DownloadState::Paused)]
        );
    }
}
