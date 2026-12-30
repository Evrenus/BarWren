//! The jobs and their rules. Pure: the caller passes the time.
//!
//! Requests must have passed [`Request::validate`] before they come here.

use std::time::Duration;

use barwren_protocol::{
    ErrorCode, FinishTask, Lifetime, Outcome, Progress, Request, Response, Source, StartTask,
    TaskState, TaskSummary, UpdateTask, limits,
};

use crate::card::Card;
use crate::eta::Eta;

pub const SUCCESS_SHOWN: Duration = Duration::from_secs(2);
pub const FAILURE_SHOWN: Duration = Duration::from_secs(10);
pub const STALE_AFTER: Duration = Duration::from_secs(10 * 60);
pub const EXPIRES_AFTER: Duration = Duration::from_secs(60 * 60);

pub const ID_CHARS: usize = 8;
/// No `0`/`o` and no `1`/`i`/`l`.
const ID_ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";

pub type ConnectionId = u64;

/// A failure that still has to be reported with a notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub title: String,
    pub message: Option<String>,
}

#[derive(Debug)]
struct Task {
    id: String,
    title: String,
    source: Source,
    project: Option<String>,
    step: Option<String>,
    progress: Progress,
    known_total: Option<u64>,
    message: Option<String>,
    lifetime: Lifetime,
    /// The connection that owns a process or session task.
    owner: Option<ConnectionId>,
    created: Duration,
    elapsed_before: Duration,
    updated: Duration,
    finished: Option<(Outcome, Duration)>,
    hidden: bool,
    eta: Eta,
}

impl Task {
    fn state(&self) -> TaskState {
        match self.finished {
            None => TaskState::Running,
            Some((Outcome::Success, _)) => TaskState::Succeeded,
            Some((Outcome::Failure, _)) => TaskState::Failed,
        }
    }

    fn removed_at(&self) -> Option<Duration> {
        match self.finished {
            Some((Outcome::Success, at)) => Some(at + SUCCESS_SHOWN),
            Some((Outcome::Failure, at)) => Some(at + FAILURE_SHOWN),
            None if self.lifetime == Lifetime::Process => None,
            None => Some(self.updated + EXPIRES_AFTER),
        }
    }

    fn elapsed_ms(&self, now: Duration) -> u64 {
        let end = self.finished.map_or(now, |(_, at)| at);
        let elapsed = self.elapsed_before + end.saturating_sub(self.created);
        elapsed.as_millis().try_into().unwrap_or(u64::MAX)
    }

    fn stale_minutes(&self, now: Duration) -> Option<u64> {
        let silence = now.saturating_sub(self.updated);
        (self.finished.is_none() && silence >= STALE_AFTER).then_some(silence.as_secs() / 60)
    }

    fn set_progress(&mut self, progress: Progress, now: Duration) {
        let same_scale = match (self.progress, progress) {
            (Progress::Steps { total: a, .. }, Progress::Steps { total: b, .. }) => a == b,
            (Progress::Percent { .. }, Progress::Percent { .. }) => true,
            _ => false,
        };
        if !same_scale {
            self.eta.reset();
        }
        self.progress = progress;
        if let Some(fraction) = progress.fraction() {
            self.eta.record(now, fraction);
        }
    }

    fn card(&mut self, now: Duration) -> Card {
        let stale_minutes = self.stale_minutes(now);
        let eta_seconds = if self.finished.is_none() && stale_minutes.is_none() {
            self.eta.display(now)
        } else {
            None
        };
        Card {
            id: self.id.clone(),
            title: self.title.clone(),
            source: self.source,
            project: self.project.clone(),
            step: self.step.clone(),
            state: self.state(),
            progress: self.progress,
            elapsed_ms: self.elapsed_ms(now),
            eta_seconds,
            stale_minutes,
            message: self.message.clone(),
        }
    }

    fn summary(&self, now: Duration) -> TaskSummary {
        TaskSummary {
            id: self.id.clone(),
            title: self.title.clone(),
            source: self.source,
            project: self.project.clone(),
            step: self.step.clone(),
            state: self.state(),
            progress: self.progress,
            elapsed_ms: self.elapsed_ms(now),
        }
    }
}

#[derive(Debug, Default)]
pub struct Store {
    /// Oldest first. Never longer than [`limits::MAX_ACTIVE_TASKS`].
    tasks: Vec<Task>,
    failures: Vec<Failure>,
    panel_hidden: bool,
}

impl Store {
    /// Applies a validated request of one connection.
    pub fn handle(
        &mut self,
        connection: ConnectionId,
        request: Request,
        now: Duration,
    ) -> Response {
        self.expire(now);
        match request {
            Request::Start(task) => self.start(connection, task, now),
            Request::Update(update) => self.update(connection, update, now),
            Request::Finish(finish) => self.finish(connection, finish, now),
            Request::List => Response::Tasks {
                tasks: self.tasks.iter().rev().map(|t| t.summary(now)).collect(),
            },
        }
    }

    fn start(&mut self, connection: ConnectionId, task: StartTask, now: Duration) -> Response {
        if self.tasks.len() >= limits::MAX_ACTIVE_TASKS {
            // A finished card only waits for its closing time, so it makes room for a real job.
            match self.tasks.iter().position(|t| t.finished.is_some()) {
                Some(finished) => {
                    self.tasks.remove(finished);
                }
                None => {
                    return Response::error(
                        ErrorCode::TooManyTasks,
                        format_args!("{} jobs are already running", limits::MAX_ACTIVE_TASKS),
                    );
                }
            }
        }
        let id = loop {
            match random_id() {
                Ok(id) if self.tasks.iter().any(|t| t.id == id) => {}
                Ok(id) => break id,
                Err(_) => {
                    return Response::error(ErrorCode::Invalid, "no random numbers available");
                }
            }
        };
        let owner = match task.lifetime {
            Lifetime::Process | Lifetime::Session => Some(connection),
            Lifetime::Detached => None,
        };
        let mut new = Task {
            id: id.clone(),
            title: task.title,
            source: task.source,
            project: task.project,
            step: task.step,
            progress: Progress::Unknown,
            known_total: task.total,
            message: None,
            lifetime: task.lifetime,
            owner,
            created: now,
            elapsed_before: Duration::from_millis(task.elapsed_ms),
            updated: now,
            finished: None,
            hidden: false,
            eta: Eta::default(),
        };
        if let Some(total) = task.total {
            new.set_progress(Progress::Steps { current: 0, total }, now);
        }
        self.tasks.push(new);
        self.panel_hidden = false;
        Response::Started { id }
    }

    /// The running task with this id, if this connection may change it.
    fn changeable(
        &mut self,
        connection: ConnectionId,
        id: &str,
    ) -> Result<&mut Task, Box<Response>> {
        // A foreign or finished task gets the same answer as a missing one.
        self.tasks
            .iter_mut()
            .find(|t| t.id == id && t.finished.is_none())
            .filter(|t| t.owner.is_none_or(|owner| owner == connection))
            .ok_or_else(|| {
                Box::new(Response::error(
                    ErrorCode::UnknownTask,
                    "no running job of this connection has this id",
                ))
            })
    }

    fn update(&mut self, connection: ConnectionId, update: UpdateTask, now: Duration) -> Response {
        let task = match self.changeable(connection, &update.id) {
            Ok(task) => task,
            Err(response) => return *response,
        };
        let total = update.total.or(task.known_total);
        let progress = match (update.percent, update.current, total) {
            (Some(value), _, _) => Some(Progress::Percent { value }),
            (None, Some(_), None) => {
                return Response::error(ErrorCode::Invalid, "current needs a total");
            }
            (None, Some(current), Some(total)) => Some(Progress::Steps { current, total }),
            (None, None, _) => update.total.map(|total| {
                let current = match task.progress {
                    Progress::Steps { current, .. } => current,
                    _ => 0,
                };
                Progress::Steps { current, total }
            }),
        };
        if let Some(Progress::Steps { current, total }) = progress
            && current > total
        {
            return Response::error(ErrorCode::Invalid, "current is larger than total");
        }
        task.known_total = total;
        if let Some(progress) = progress {
            task.set_progress(progress, now);
        }
        if update.step.is_some() {
            task.step = update.step;
        }
        task.updated = now;
        Response::Ok
    }

    fn finish(&mut self, connection: ConnectionId, finish: FinishTask, now: Duration) -> Response {
        let task = match self.changeable(connection, &finish.id) {
            Ok(task) => task,
            Err(response) => return *response,
        };
        task.finished = Some((finish.outcome, now));
        task.message = finish.message;
        if finish.outcome == Outcome::Failure {
            let failure = Failure {
                title: task.title.clone(),
                message: task.message.clone(),
            };
            self.failures.push(failure);
        }
        Response::Ok
    }

    /// Removes the running tasks of a closed connection. Finished ones keep their closing time.
    pub fn disconnect(&mut self, connection: ConnectionId) {
        self.tasks
            .retain(|t| t.owner != Some(connection) || t.finished.is_some());
    }

    pub fn owns_running_task(&self, connection: ConnectionId) -> bool {
        self.tasks
            .iter()
            .any(|t| t.owner == Some(connection) && t.finished.is_none())
    }

    /// Removes every task whose time is over.
    pub fn expire(&mut self, now: Duration) {
        self.tasks
            .retain(|t| t.removed_at().is_none_or(|at| now < at));
    }

    /// When [`Store::expire`] has something to do next.
    pub fn next_expiry(&self) -> Option<Duration> {
        self.tasks.iter().filter_map(Task::removed_at).min()
    }

    /// Hides one card. The job goes on.
    pub fn hide_card(&mut self, id: &str) {
        if let Some(task) = self.tasks.iter_mut().find(|t| t.id == id) {
            task.hidden = true;
        }
    }

    /// Hides the panel until [`Store::show_all`] or until a new job starts.
    pub fn hide_panel(&mut self) {
        self.panel_hidden = true;
    }

    /// Shows the panel with every card, also those that were hidden one by one.
    pub fn show_all(&mut self) {
        self.panel_hidden = false;
        for task in &mut self.tasks {
            task.hidden = false;
        }
    }

    /// The cards on the screen, newest first. Empty while the panel is hidden.
    pub fn cards(&mut self, now: Duration) -> Vec<Card> {
        if self.panel_hidden {
            return Vec::new();
        }
        self.tasks
            .iter_mut()
            .rev()
            .filter(|t| !t.hidden)
            .map(|t| t.card(now))
            .collect()
    }

    pub fn running(&self) -> usize {
        self.tasks.iter().filter(|t| t.finished.is_none()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    /// Hands out each failure once.
    pub fn take_failures(&mut self) -> Vec<Failure> {
        std::mem::take(&mut self.failures)
    }
}

/// An id from the random generator of the system. Every character is equally likely.
fn random_id() -> Result<String, getrandom::Error> {
    let limit = 256 - 256 % ID_ALPHABET.len();
    let mut id = String::with_capacity(ID_CHARS);
    while id.len() < ID_CHARS {
        let mut bytes = [0u8; 2 * ID_CHARS];
        getrandom::fill(&mut bytes)?;
        let chars = bytes
            .iter()
            .map(|&b| usize::from(b))
            .filter(|&b| b < limit)
            .map(|b| char::from(ID_ALPHABET[b % ID_ALPHABET.len()]));
        id.extend(chars.take(ID_CHARS - id.len()));
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    const ME: ConnectionId = 1;
    const OTHER: ConnectionId = 2;

    const fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    fn job(lifetime: Lifetime) -> StartTask {
        StartTask {
            title: "Build".into(),
            source: Source::Other,
            lifetime,
            project: None,
            step: None,
            total: None,
            elapsed_ms: 0,
        }
    }

    fn start(store: &mut Store, task: StartTask, now: Duration) -> String {
        match store.handle(ME, Request::Start(task), now) {
            Response::Started { id } => id,
            other => panic!("{other:?}"),
        }
    }

    fn update(id: &str) -> UpdateTask {
        UpdateTask {
            id: id.into(),
            ..UpdateTask::default()
        }
    }

    fn steps(id: &str, current: Option<u64>, total: Option<u64>) -> Request {
        Request::Update(UpdateTask {
            current,
            total,
            ..update(id)
        })
    }

    fn percent(id: &str, value: f64) -> Request {
        Request::Update(UpdateTask {
            percent: Some(value),
            ..update(id)
        })
    }

    fn finish(id: &str, outcome: Outcome) -> Request {
        Request::Finish(FinishTask {
            id: id.into(),
            outcome,
            message: Some("done".into()),
        })
    }

    fn is_error(response: &Response, expected: ErrorCode) -> bool {
        matches!(response, Response::Error { code, .. } if *code == expected)
    }

    fn progress(store: &mut Store, now: Duration) -> Progress {
        store.cards(now)[0].progress
    }

    #[test]
    fn progress_kinds_and_totals() {
        let mut store = Store::default();
        let now = secs(100);
        let id = start(&mut store, job(Lifetime::Detached), now);
        assert_eq!(progress(&mut store, now), Progress::Unknown);
        let response = store.handle(ME, steps(&id, Some(1), None), now);
        assert!(is_error(&response, ErrorCode::Invalid));

        let steps_of = |current, total| Progress::Steps { current, total };
        for (request, expected) in [
            (percent(&id, 40.0), Progress::Percent { value: 40.0 }),
            (steps(&id, None, Some(10)), steps_of(0, 10)),
            (steps(&id, Some(4), None), steps_of(4, 10)),
            (steps(&id, None, Some(8)), steps_of(4, 8)),
            (percent(&id, 60.0), Progress::Percent { value: 60.0 }),
            (steps(&id, Some(5), None), steps_of(5, 8)),
            (steps(&id, Some(12), Some(20)), steps_of(12, 20)),
        ] {
            assert_eq!(store.handle(ME, request, now), Response::Ok);
            assert_eq!(progress(&mut store, now), expected);
        }

        for request in [steps(&id, Some(21), None), steps(&id, None, Some(11))] {
            let response = store.handle(ME, request, now);
            assert!(is_error(&response, ErrorCode::Invalid));
            assert_eq!(progress(&mut store, now), steps_of(12, 20));
        }
    }

    #[test]
    fn a_total_at_the_start_gives_steps() {
        let mut store = Store::default();
        let task = StartTask {
            total: Some(3),
            ..job(Lifetime::Process)
        };
        start(&mut store, task, secs(1));
        assert_eq!(
            progress(&mut store, secs(1)),
            Progress::Steps {
                current: 0,
                total: 3
            }
        );
    }

    #[test]
    fn a_rejected_update_changes_nothing() {
        let mut store = Store::default();
        let id = start(&mut store, job(Lifetime::Detached), secs(0));
        let bad = Request::Update(UpdateTask {
            current: Some(1),
            step: Some("new".into()),
            ..update(&id)
        });
        store.handle(ME, bad, secs(660));
        let card = &store.cards(secs(660))[0];
        assert_eq!(card.step, None);
        assert_eq!(card.stale_minutes, Some(11));
    }

    #[test]
    fn success_stays_two_seconds() {
        let mut store = Store::default();
        let id = start(&mut store, job(Lifetime::Process), secs(0));
        store.handle(ME, finish(&id, Outcome::Success), secs(5));
        store.disconnect(ME);
        let card = &store.cards(secs(6))[0];
        assert_eq!(card.state, TaskState::Succeeded);
        assert_eq!(card.elapsed_ms, 5_000);
        assert_eq!(card.message.as_deref(), Some("done"));
        assert_eq!(store.next_expiry(), Some(secs(7)));
        store.expire(secs(7) - Duration::from_nanos(1));
        assert_eq!(store.cards(secs(6)).len(), 1);
        store.expire(secs(7));
        assert!(store.is_empty());
        assert!(store.take_failures().is_empty());
    }

    #[test]
    fn failure_stays_ten_seconds_and_is_reported_once() {
        let mut store = Store::default();
        let id = start(&mut store, job(Lifetime::Detached), secs(0));
        store.hide_card(&id);
        store.handle(ME, finish(&id, Outcome::Failure), secs(5));
        for request in [
            finish(&id, Outcome::Failure),
            finish(&id, Outcome::Success),
            percent(&id, 10.0),
        ] {
            let response = store.handle(ME, request, secs(6));
            assert!(is_error(&response, ErrorCode::UnknownTask));
        }
        assert_eq!(store.take_failures().len(), 1);
        assert!(store.take_failures().is_empty());
        assert_eq!(store.next_expiry(), Some(secs(15)));
        store.show_all();
        let card = &store.cards(secs(14))[0];
        assert_eq!(card.state, TaskState::Failed);
        assert_eq!(card.progress, Progress::Unknown);
        store.expire(secs(15));
        assert!(store.is_empty());
    }

    #[test]
    fn silence_makes_a_task_stale_and_a_sign_of_life_ends_it() {
        let mut store = Store::default();
        let id = start(&mut store, job(Lifetime::Detached), secs(0));
        let stale = |store: &mut Store, s| store.cards(secs(s))[0].stale_minutes;
        assert_eq!(stale(&mut store, 599), None);
        assert_eq!(stale(&mut store, 600), Some(10));
        assert_eq!(stale(&mut store, 779), Some(12));
        store.handle(ME, Request::Update(update(&id)), secs(780));
        assert_eq!(stale(&mut store, 780), None);
        store.handle(ME, finish(&id, Outcome::Failure), secs(781));
        assert_eq!(stale(&mut store, 5_000), None);
    }

    #[test]
    fn only_process_tasks_live_without_updates() {
        let mut store = Store::default();
        for lifetime in [Lifetime::Detached, Lifetime::Session, Lifetime::Process] {
            start(&mut store, job(lifetime), secs(0));
        }
        store.expire(secs(3_599));
        assert_eq!(store.running(), 3);
        store.expire(secs(3_600));
        assert_eq!(store.running(), 1);
        store.expire(secs(1_000_000));
        assert_eq!(store.running(), 1);
        assert_eq!(store.next_expiry(), None);
    }

    #[test]
    fn a_closed_connection_takes_its_running_tasks_away() {
        let mut store = Store::default();
        for lifetime in [Lifetime::Detached, Lifetime::Session, Lifetime::Process] {
            start(&mut store, job(lifetime), secs(0));
        }
        assert!(store.owns_running_task(ME));
        store.disconnect(OTHER);
        assert_eq!(store.running(), 3);
        store.disconnect(ME);
        assert_eq!(store.running(), 1);
        assert!(!store.owns_running_task(ME));
        assert!(store.take_failures().is_empty());
    }

    #[test]
    fn only_the_owner_changes_an_attached_task() {
        let mut store = Store::default();
        for lifetime in [Lifetime::Session, Lifetime::Process] {
            let id = start(&mut store, job(lifetime), secs(0));
            for request in [percent(&id, 1.0), finish(&id, Outcome::Success)] {
                let response = store.handle(OTHER, request, secs(1));
                assert!(is_error(&response, ErrorCode::UnknownTask));
            }
        }
        let id = start(&mut store, job(Lifetime::Detached), secs(0));
        assert_eq!(
            store.handle(OTHER, percent(&id, 1.0), secs(1)),
            Response::Ok
        );
        assert_eq!(
            store.handle(OTHER, finish(&id, Outcome::Success), secs(1)),
            Response::Ok
        );
    }

    #[test]
    fn hidden_cards_stay_in_the_list() {
        let mut store = Store::default();
        let first = start(&mut store, job(Lifetime::Detached), secs(0));
        let second = start(&mut store, job(Lifetime::Detached), secs(1));
        store.hide_card(&second);
        let ids = |store: &mut Store| -> Vec<String> {
            store.cards(secs(2)).into_iter().map(|c| c.id).collect()
        };
        assert_eq!(ids(&mut store), std::slice::from_ref(&first));
        let Response::Tasks { tasks } = store.handle(OTHER, Request::List, secs(2)) else {
            panic!()
        };
        let listed: Vec<_> = tasks.into_iter().map(|t| t.id).collect();
        assert_eq!(listed, [second.clone(), first.clone()]);
        store.show_all();
        assert_eq!(ids(&mut store), [second, first]);
    }

    #[test]
    fn a_hidden_panel_comes_back_with_a_new_job() {
        let mut store = Store::default();
        let id = start(&mut store, job(Lifetime::Detached), secs(0));
        store.hide_panel();
        store.handle(ME, percent(&id, 5.0), secs(1));
        assert!(store.cards(secs(1)).is_empty());
        assert_eq!(store.running(), 1);
        start(&mut store, job(Lifetime::Detached), secs(2));
        assert_eq!(store.cards(secs(2)).len(), 2);
    }

    #[test]
    fn elapsed_time_can_start_in_the_past() {
        let mut store = Store::default();
        let task = StartTask {
            elapsed_ms: 90_000,
            ..job(Lifetime::Detached)
        };
        // The computer was started only ten seconds ago.
        start(&mut store, task, secs(10));
        assert_eq!(store.cards(secs(15))[0].elapsed_ms, 95_000);
        assert_eq!(store.cards(secs(15))[0].stale_minutes, None);
    }

    #[test]
    fn running_tasks_are_limited_and_finished_ones_make_room() {
        let mut store = Store::default();
        let ids: Vec<_> = (0..limits::MAX_ACTIVE_TASKS)
            .map(|_| start(&mut store, job(Lifetime::Detached), secs(0)))
            .collect();
        let one_more = Request::Start(job(Lifetime::Detached));
        let response = store.handle(ME, one_more, secs(0));
        assert!(is_error(&response, ErrorCode::TooManyTasks));
        store.handle(ME, finish(&ids[3], Outcome::Failure), secs(1));
        start(&mut store, job(Lifetime::Detached), secs(1));
        assert_eq!(store.running(), limits::MAX_ACTIVE_TASKS);
        assert_eq!(store.take_failures().len(), 1);
    }

    #[test]
    fn eta_is_shown_and_hidden_with_the_state() {
        let mut store = Store::default();
        let id = start(&mut store, job(Lifetime::Detached), secs(0));
        for s in 0..=20 {
            store.handle(ME, percent(&id, s as f64), secs(s));
        }
        assert_eq!(store.cards(secs(20))[0].eta_seconds, Some(80));
        assert_eq!(store.cards(secs(20 + 600))[0].eta_seconds, None);
        // Steps have another scale, so the old rate means nothing.
        store.handle(ME, steps(&id, Some(1), Some(3)), secs(630));
        assert_eq!(store.cards(secs(630))[0].eta_seconds, None);
    }

    #[test]
    fn ids_are_short_clear_and_different() {
        let ids: HashSet<String> = (0..2_000).map(|_| random_id().unwrap()).collect();
        assert_eq!(ids.len(), 2_000);
        for id in ids {
            assert_eq!(id.len(), ID_CHARS);
            assert!(id.bytes().all(|b| ID_ALPHABET.contains(&b)), "{id}");
        }
        let valid = steps(&random_id().unwrap(), Some(1), None);
        assert!(valid.validate().is_ok());
    }
}
