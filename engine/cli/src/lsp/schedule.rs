//! One turn per ready project, regardless of how many files it has open.

use super::{Event, Path, PathBuf, Sender};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use tokio::runtime::Runtime;

const WORKERS: usize = 2;

pub(super) trait Job: Send + Sized + 'static {
    type Worker: Send;
    fn worker(events: Sender<Event>) -> Self::Worker;
    /// Release the server connection, retaining the registration for the project's next job.
    fn disconnect(worker: &mut Self::Worker);
    fn root(&self) -> &Path;
    fn document(&self) -> Option<&str> {
        None
    }
    fn run(self, worker: &mut Self::Worker, runtime: &Runtime, turn: Turn);
}

/// Where a job stands among every job sent to the pool: its own place in the order they were sent,
/// and the newest place sent when a worker took it. A job whose place is no later than another's
/// `newest` was sent before that one was taken.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Turn {
    pub(super) sent: u64,
    pub(super) newest: u64,
}

struct Project<J: Job> {
    // Only the thread running this project's job can own its sessions.
    worker: Option<J::Worker>,
    jobs: BTreeMap<u64, J>,
}

struct Queue<J: Job> {
    projects: HashMap<PathBuf, Project<J>>,
    ready: VecDeque<PathBuf>,
    /// The most recent projects not running a job, at most one per thread in the pool.
    idle: VecDeque<PathBuf>,
    documents: HashMap<String, (PathBuf, u64)>,
    next: u64,
}

impl<J: Job> Queue<J> {
    fn new() -> Self {
        Self { projects: HashMap::new(), ready: VecDeque::new(), idle: VecDeque::new(), documents: HashMap::new(), next: 0 }
    }

    fn push(&mut self, job: J, events: &Sender<Event>) {
        self.next += 1;
        // The newest text goes after any intervening registrations, even if the document
        // changed projects. Remove its previous turn without scanning every queued file.
        let old = job.document().and_then(|uri| self.documents.insert(uri.to_owned(), (job.root().to_owned(), self.next)));
        let project = self.projects.entry(job.root().to_owned()).or_insert_with(|| Project { worker: Some(J::worker(events.clone())), jobs: BTreeMap::new() });
        if project.worker.is_some() && project.jobs.is_empty() {
            self.ready.push_back(job.root().to_owned());
        }
        project.jobs.insert(self.next, job);
        if let Some((root, index)) = old {
            let previous = self.projects.get_mut(&root).unwrap();
            previous.jobs.remove(&index);
            if previous.worker.is_some() && previous.jobs.is_empty() {
                self.ready.retain(|key| key != &root);
            }
        }
    }

    fn take(&mut self) -> Option<(PathBuf, J::Worker, J, Turn)> {
        let root = self.ready.pop_front()?;
        self.idle.retain(|key| key != &root);
        let project = self.projects.get_mut(&root).unwrap();
        let (sent, job) = project.jobs.pop_first().unwrap();
        if let Some(uri) = job.document() {
            self.documents.remove(uri);
        }
        Some((root, project.worker.take().unwrap(), job, Turn { sent, newest: self.next }))
    }

    fn finish(&mut self, root: PathBuf, worker: J::Worker) {
        if self.idle.len() == WORKERS {
            let oldest = self.idle.pop_front().unwrap();
            J::disconnect(self.projects.get_mut(&oldest).unwrap().worker.as_mut().unwrap());
        }
        self.idle.push_back(root.clone());
        let project = self.projects.get_mut(&root).unwrap();
        project.worker = Some(worker);
        if !project.jobs.is_empty() {
            self.ready.push_back(root);
        }
    }
}

pub(super) struct Pool<J: Job> {
    events: Sender<Event>,
    queue: Mutex<Option<Queue<J>>>,
    ready: Condvar,
}

impl<J: Job> Pool<J> {
    pub(super) fn new(events: Sender<Event>) -> Arc<Self> {
        Arc::new(Self { events, queue: Mutex::new(Some(Queue::new())), ready: Condvar::new() })
    }

    pub(super) fn start(runtime: Arc<Runtime>, events: Sender<Event>) -> Arc<Self> {
        let pool = Self::new(events);
        for _ in 0..WORKERS {
            let pool = pool.clone();
            let runtime = runtime.clone();
            // Walking an analysis needs the engine's stack, as in the command itself.
            std::thread::spawn(move || reylo_engine_core::stack::host(|| pool.work(&runtime)));
        }
        pool
    }

    /// Inspect a submission without running the database workers.
    #[cfg(test)]
    pub(super) fn take(&self) -> Option<J> {
        let mut guard = self.queue.lock().unwrap();
        let queue = guard.as_mut()?;
        let (root, worker, job, _) = queue.take()?;
        queue.finish(root, worker);
        Some(job)
    }

    pub(super) fn send(&self, job: J) {
        if let Some(queue) = self.queue.lock().unwrap().as_mut() {
            queue.push(job, &self.events);
            self.ready.notify_one();
        }
    }

    fn work(&self, runtime: &Runtime) {
        let mut guard = self.queue.lock().unwrap();
        while let Some(queue) = guard.as_mut() {
            let Some((root, mut worker, job, turn)) = queue.take() else {
                guard = self.ready.wait(guard).unwrap();
                continue;
            };
            drop(guard);
            job.run(&mut worker, runtime, turn);
            guard = self.queue.lock().unwrap();
            let Some(queue) = guard.as_mut() else { return };
            queue.finish(root, worker);
        }
    }

    // Do not drain the backlog or wait for a locked database on exit.
    pub(super) fn stop(&self) {
        let pending = self.queue.lock().unwrap().take();
        self.ready.notify_all();
        drop(pending);
    }
}

#[cfg(test)]
mod tests {
    use super::super::AnalyzeJob::{Register, Statement};
    use super::super::PlaceId;
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    fn place(root: &str) -> PlaceId {
        PlaceId { root: root.into(), generation: 0 }
    }

    #[test]
    fn a_busy_project_waits_its_turn_with_only_the_latest_text() {
        let (events, _) = mpsc::channel();
        let mut queue = Queue::new();
        let register = |root: &str| Register { place: place(root), database: None, base: root.into(), project: None };
        let statement = |uri: &str, text: &str| Statement { place: place("a"), uri: uri.into(), text: text.into(), epoch: 0 };
        queue.push(register("a"), &events);
        let (a, owner, _, _) = queue.take().unwrap();
        queue.push(statement("x", "old"), &events);
        queue.push(statement("y", "other"), &events);
        queue.push(register("a"), &events);
        queue.push(statement("x", "new"), &events);
        assert!(queue.take().is_none());

        queue.push(register("b"), &events);
        queue.finish(a, owner);
        assert_eq!(queue.take().unwrap().0, Path::new("b"));
        let (a, owner, first, _) = queue.take().unwrap();
        assert!(matches!(first, Statement { text, .. } if text == "other"));
        queue.finish(a, owner);
        let (a, owner, second, _) = queue.take().unwrap();
        assert!(matches!(second, Register { .. }));
        queue.finish(a, owner);
        let (a, owner, third, _) = queue.take().unwrap();
        assert!(matches!(third, Statement { text, .. } if text == "new"));
        queue.finish(a, owner);
        assert!(queue.take().is_none());
    }

    #[test]
    fn a_job_knows_which_jobs_were_sent_before_it_was_taken() {
        let (events, _) = mpsc::channel();
        let mut queue = Queue::new();
        let statement = |uri: &str, text: &str| Statement { place: place("a"), uri: uri.into(), text: text.into(), epoch: 0 };
        queue.push(statement("x", "1"), &events);
        queue.push(statement("y", "1"), &events);
        let (a, owner, _, first) = queue.take().unwrap();
        assert_eq!(first, Turn { sent: 1, newest: 2 });
        queue.push(statement("z", "1"), &events);
        queue.finish(a, owner);
        let (a, owner, _, second) = queue.take().unwrap();
        assert_eq!(second, Turn { sent: 2, newest: 3 });
        // Newer text takes a new place, after every job already taken.
        queue.push(statement("z", "2"), &events);
        queue.finish(a, owner);
        let (_, _, job, third) = queue.take().unwrap();
        assert!(matches!(job, Statement { text, .. } if text == "2"));
        assert_eq!(third, Turn { sent: 4, newest: 4 });
    }

    #[test]
    fn a_document_that_moves_does_not_leave_a_turn_in_its_old_project() {
        let (events, _) = mpsc::channel();
        let mut queue = Queue::new();
        for root in ["a", "b", "a"] {
            queue.push(Statement { place: place(root), uri: "x".into(), text: root.into(), epoch: 0 }, &events);
        }
        let (root, owner, job, _) = queue.take().unwrap();
        assert_eq!(root, Path::new("a"));
        assert!(matches!(job, Statement { text, .. } if text == "a"));
        queue.finish(root, owner);
        assert!(queue.take().is_none());
    }

    #[test]
    fn stopping_a_full_pool_discards_the_backlog_and_releases_the_workers() {
        struct Wait(&'static str, mpsc::Receiver<()>);
        impl Job for Wait {
            type Worker = Sender<Event>;
            fn worker(events: Sender<Event>) -> Self::Worker {
                events
            }
            fn disconnect(_: &mut Self::Worker) {}
            fn root(&self) -> &Path {
                Path::new(self.0)
            }
            fn run(self, events: &mut Self::Worker, _: &Runtime, _: Turn) {
                events.send(Event::Closed).unwrap();
                let _ = self.1.recv();
            }
        }

        let (events, started) = mpsc::channel();
        let pool = Pool::start(Arc::new(tokio::runtime::Builder::new_current_thread().build().unwrap()), events);
        let (a, first) = mpsc::channel();
        let (b, second) = mpsc::channel();
        pool.send(Wait("a", first));
        pool.send(Wait("b", second));
        let timeout = Duration::from_secs(10);
        started.recv_timeout(timeout).unwrap();
        started.recv_timeout(timeout).unwrap();
        pool.send(Wait("c", mpsc::channel().1));
        pool.stop();
        pool.send(Wait("d", mpsc::channel().1));
        drop((pool, a, b));
        assert!(matches!(started.recv_timeout(timeout), Err(mpsc::RecvTimeoutError::Disconnected)));
    }
}
