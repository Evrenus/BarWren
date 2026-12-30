//! Turns changes of the store into frames for the panel, with as few wake-ups as possible.

use std::time::Duration;

use tokio::time::{Instant, sleep_until, timeout};

use barwren_protocol::{Progress, TaskState};

use crate::card::Card;
use crate::hub::Hub;
use crate::store::Failure;

/// At most ten frames in a second.
const MIN_INTERVAL: Duration = Duration::from_millis(100);
/// Running cards show times that change without a report.
const TICK: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Frame {
    /// The visible cards, newest first. The panel is hidden while there is none.
    pub cards: Vec<Card>,
    /// All running jobs, also the hidden ones.
    pub running: usize,
    /// There is a card that the panel can show, also when it is hidden now.
    pub any: bool,
}

impl Frame {
    /// When a time on the screen changes next. `None` without a running card.
    fn next_tick(&self) -> Option<Duration> {
        self.cards
            .iter()
            .filter(|card| card.state == TaskState::Running)
            .map(|card| {
                if card.progress == Progress::Unknown || card.eta_seconds.is_none() {
                    // Shows the elapsed time in full seconds. Waiting for the next one, and not
                    // for a second, keeps the delay of each wake-up from adding up.
                    TICK - Duration::from_millis(card.elapsed_ms % 1_000)
                } else {
                    TICK
                }
            })
            .min()
    }
}

/// Calls `on_frame` for every new frame and `on_failure` once for every failed job.
///
/// Sleeps until something changes when no clock is on the screen.
pub async fn run(hub: &Hub, mut on_frame: impl FnMut(&Frame), mut on_failure: impl FnMut(Failure)) {
    let mut last = Frame::default();
    loop {
        let shown_at = Instant::now();
        let (frame, failures, expires_in) = hub.access(|store, now| {
            store.expire(now);
            let frame = Frame {
                cards: store.cards(now),
                running: store.running(),
                any: !store.is_empty(),
            };
            let expires_in = store.next_expiry().map(|at| at.saturating_sub(now));
            (frame, store.take_failures(), expires_in)
        });
        failures.into_iter().for_each(&mut on_failure);
        if frame != last {
            on_frame(&frame);
            last = frame;
        }

        match [expires_in, last.next_tick()].into_iter().flatten().min() {
            // Both ways to wake up have the same result: look at the store again.
            Some(wait) => drop(timeout(wait, hub.changed()).await),
            None => hub.changed().await,
        }
        sleep_until(shown_at + MIN_INTERVAL).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use barwren_protocol::{
        FinishTask, Lifetime, Outcome, Request, Response, Source, StartTask, UpdateTask,
    };

    use super::*;
    use tokio::time::sleep;

    #[derive(Default)]
    struct Log {
        frames: Vec<Frame>,
        failures: usize,
    }

    fn start_feed(hub: &Arc<Hub>) -> Arc<Mutex<Log>> {
        let log = Arc::new(Mutex::new(Log::default()));
        let (hub, frames, failures) = (hub.clone(), log.clone(), log.clone());
        tokio::spawn(async move {
            run(
                &hub,
                move |frame| frames.lock().unwrap().frames.push(frame.clone()),
                move |_| failures.lock().unwrap().failures += 1,
            )
            .await;
        });
        log
    }

    fn start_job(hub: &Hub) -> String {
        let task = StartTask {
            title: "Job".into(),
            source: Source::Other,
            lifetime: Lifetime::Detached,
            project: None,
            step: None,
            total: None,
            elapsed_ms: 0,
        };
        match hub.change(|store, now| store.handle(1, Request::Start(task), now)) {
            Response::Started { id } => id,
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn coalesces_many_updates() {
        let hub = Hub::new();
        let log = start_feed(&hub);
        let id = start_job(&hub);
        let begin = Instant::now();
        let mut percent = 0.0;
        while begin.elapsed() < Duration::from_millis(1_000) {
            percent = (percent + 0.1) % 100.0;
            let update = UpdateTask {
                id: id.clone(),
                percent: Some(percent),
                ..UpdateTask::default()
            };
            hub.change(|store, now| store.handle(1, Request::Update(update), now));
            sleep(Duration::from_millis(1)).await;
        }
        let frames = log.lock().unwrap().frames.len();
        assert!((4..=12).contains(&frames), "{frames}");
    }

    #[tokio::test]
    async fn ticks_only_while_a_running_card_is_visible() {
        let hub = Hub::new();
        let log = start_feed(&hub);
        start_job(&hub);
        sleep(Duration::from_millis(2_500)).await;
        let ticking = log.lock().unwrap().frames.len();
        assert!((2..=4).contains(&ticking), "{ticking}");

        hub.change(|store, _| store.hide_panel());
        sleep(Duration::from_millis(300)).await;
        let hidden = log.lock().unwrap().frames.clone();
        assert!(hidden.last().unwrap().cards.is_empty());
        assert_eq!(hidden.last().unwrap().running, 1);
        sleep(Duration::from_millis(1_500)).await;
        assert_eq!(log.lock().unwrap().frames.len(), hidden.len());
    }

    #[tokio::test]
    async fn the_elapsed_time_skips_no_second() {
        let hub = Hub::new();
        let log = start_feed(&hub);
        // The two cards change at different moments.
        start_job(&hub);
        sleep(Duration::from_millis(400)).await;
        start_job(&hub);
        sleep(Duration::from_millis(5_300)).await;
        let frames = log.lock().unwrap().frames.clone();
        let last = frames.last().unwrap();
        assert_eq!(last.cards.len(), 2);
        for card in &last.cards {
            let mut seconds: Vec<u64> = frames
                .iter()
                .flat_map(|f| f.cards.iter().filter(|c| c.id == card.id))
                .map(|c| c.elapsed_ms / 1_000)
                .collect();
            seconds.dedup();
            assert_eq!(seconds, [0, 1, 2, 3, 4, 5]);
        }
        assert!(frames.len() <= 16, "{}", frames.len());
    }

    #[test]
    fn waits_for_the_next_full_second() {
        let store = Hub::new();
        start_job(&store);
        let mut card = store.access(|store, now| store.cards(now).remove(0));
        let mut wait = |elapsed_ms, progress| {
            card.elapsed_ms = elapsed_ms;
            card.progress = progress;
            Frame {
                cards: vec![card.clone()],
                ..Frame::default()
            }
            .next_tick()
        };
        assert_eq!(
            wait(61_250, Progress::Unknown),
            Some(Duration::from_millis(750))
        );
        assert_eq!(wait(2_000, Progress::Unknown), Some(TICK));
        assert_eq!(
            wait(1_900, Progress::Percent { value: 1.0 }),
            Some(Duration::from_millis(100))
        );
        card.eta_seconds = Some(9);
        let counting_down = Frame {
            cards: vec![card],
            ..Frame::default()
        };
        assert_eq!(counting_down.next_tick(), Some(TICK));
        assert_eq!(Frame::default().next_tick(), None);
    }

    #[tokio::test]
    async fn a_hidden_panel_reports_that_the_last_job_is_gone() {
        let hub = Hub::new();
        let log = start_feed(&hub);
        let id = start_job(&hub);
        hub.change(|store, _| store.hide_panel());
        sleep(Duration::from_millis(300)).await;
        let hidden = Frame {
            running: 1,
            any: true,
            ..Frame::default()
        };
        assert_eq!(*log.lock().unwrap().frames.last().unwrap(), hidden);

        let finish = FinishTask {
            id,
            outcome: Outcome::Success,
            message: None,
        };
        hub.change(|store, now| store.handle(1, Request::Finish(finish), now));
        sleep(Duration::from_millis(500)).await;
        let finished = Frame {
            running: 0,
            ..hidden
        };
        assert_eq!(*log.lock().unwrap().frames.last().unwrap(), finished);
        sleep(Duration::from_millis(2_000)).await;
        assert_eq!(
            *log.lock().unwrap().frames.last().unwrap(),
            Frame::default()
        );
    }

    #[tokio::test]
    async fn a_success_disappears_after_two_seconds() {
        let hub = Hub::new();
        let log = start_feed(&hub);
        let id = start_job(&hub);
        let finish = FinishTask {
            id,
            outcome: Outcome::Success,
            message: None,
        };
        hub.change(|store, now| store.handle(1, Request::Finish(finish), now));
        sleep(Duration::from_millis(1_500)).await;
        let state = log.lock().unwrap().frames.last().unwrap().cards[0].state;
        assert_eq!(state, TaskState::Succeeded);
        sleep(Duration::from_millis(1_000)).await;
        let log = log.lock().unwrap();
        assert_eq!(*log.frames.last().unwrap(), Frame::default());
        assert_eq!(log.failures, 0);
    }
}
