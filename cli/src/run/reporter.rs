//! Shows the job as a card. Runs beside the job and never holds it up.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use barwren_protocol::client::{Client, ClientError};
use barwren_protocol::{
    ErrorCode, FinishTask, Lifetime, Outcome, Progress, Request, Response, Source, StartTask,
    UpdateTask, limits,
};
use tokio::sync::{oneshot, watch};
use tokio::time::{Instant, sleep, sleep_until, timeout_at};

use crate::context;

const RETRY_AFTER: Duration = Duration::from_secs(5);
/// At most 5 updates per second.
const UPDATE_INTERVAL: Duration = Duration::from_millis(200);
const SIGN_OF_LIFE_INTERVAL: Duration = Duration::from_secs(30);
/// The job does not wait for updates, so a busy app gets more time than a missing one.
const UPDATE_BUDGET: Duration = limits::CALL_BUDGET;
/// The longest delay of our own exit.
const FINISH_BUDGET: Duration = Duration::from_millis(300);
/// Part of [`FINISH_BUDGET`] that is kept for the messages after the parser is done.
const SEND_RESERVE: Duration = Duration::from_millis(150);

pub struct Card {
    pub title: String,
    pub source: Source,
    pub started: std::time::Instant,
}

struct End {
    outcome: Outcome,
    message: Option<String>,
    deadline: Instant,
}

/// Dropping it without [`Reporter::finish`] closes the connection, which removes the card.
pub struct Reporter {
    end: oneshot::Sender<End>,
    done: mpsc::Receiver<()>,
}

impl Reporter {
    pub fn start(
        card: Card,
        progress: watch::Receiver<Option<Progress>>,
        activity: Arc<AtomicBool>,
    ) -> io::Result<Self> {
        let (end, ending) = oneshot::channel();
        let (finished, done) = mpsc::channel();
        thread::Builder::new()
            .name("reporter".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                if let Ok(runtime) = runtime {
                    let feed = Feed { progress, activity };
                    runtime.block_on(report(&card, feed, Ending::new(ending)));
                }
                let _ = finished.send(());
            })?;
        Ok(Self { end, done })
    }

    /// Returns after at most [`FINISH_BUDGET`].
    pub fn finish(self, outcome: Outcome, message: Option<String>) {
        let deadline = Instant::now() + FINISH_BUDGET;
        let end = End {
            outcome,
            message,
            deadline,
        };
        if self.end.send(end).is_ok() {
            let _ = self
                .done
                .recv_timeout(deadline.saturating_duration_since(Instant::now()));
        }
    }
}

struct Feed {
    progress: watch::Receiver<Option<Progress>>,
    activity: Arc<AtomicBool>,
}

/// Waits for the end of the job.
struct Ending {
    receiver: oneshot::Receiver<End>,
    end: Option<End>,
}

impl Ending {
    fn new(receiver: oneshot::Receiver<End>) -> Self {
        Self {
            receiver,
            end: None,
        }
    }

    /// Runs `work`. After the end of the job only until the final deadline.
    /// `None` means: stop at once.
    async fn limit<T>(&mut self, work: impl Future<Output = T>) -> Option<T> {
        tokio::pin!(work);
        if self.end.is_none() {
            tokio::select! {
                biased;
                result = &mut work => return Some(result),
                end = &mut self.receiver => self.end = Some(end.ok()?),
            }
        }
        let deadline = self.end.as_ref()?.deadline;
        timeout_at(deadline, work).await.ok()
    }
}

/// Why a session ended.
enum Exit {
    Disconnected,
    Over,
}

async fn report(card: &Card, mut feed: Feed, mut ending: Ending) {
    let project = context::detect_project();
    loop {
        match ending.limit(connect(card, project.clone())).await {
            None => return,
            Some(Ok((client, id))) => {
                if let Exit::Over = session(client, id, &mut feed, &mut ending).await {
                    return;
                }
            }
            Some(Err(error)) if is_permanent(&error) => return,
            Some(Err(_)) => {}
        }
        if ending.end.is_some() {
            return;
        }
        tokio::select! {
            () = sleep(RETRY_AFTER) => {}
            _ = &mut ending.receiver => return,
        }
    }
}

fn is_permanent(error: &ClientError) -> bool {
    match error {
        ClientError::AccessDenied => true,
        ClientError::Rejected { code, .. } => {
            !matches!(code, ErrorCode::TooManyTasks | ErrorCode::RateLimited)
        }
        _ => false,
    }
}

async fn connect(card: &Card, project: Option<String>) -> Result<(Client, String), ClientError> {
    let deadline = Instant::now() + limits::CONNECT_BUDGET;
    let mut client = Client::connect(limits::CONNECT_BUDGET).await?;
    let elapsed = card.started.elapsed().min(limits::MAX_ELAPSED);
    let request = Request::Start(StartTask {
        title: card.title.clone(),
        source: card.source,
        lifetime: Lifetime::Process,
        project,
        step: None,
        total: None,
        elapsed_ms: elapsed.as_millis() as u64,
    });
    let budget = deadline.saturating_duration_since(Instant::now());
    match client.call(request, budget).await? {
        Response::Started { id } => Ok((client, id)),
        _ => Err(ClientError::Io(io::ErrorKind::InvalidData.into())),
    }
}

async fn session(mut client: Client, id: String, feed: &mut Feed, ending: &mut Ending) -> Exit {
    let mut sent: Option<Progress> = None;
    let mut next_update = Instant::now();
    let mut next_sign_of_life = Instant::now() + SIGN_OF_LIFE_INTERVAL;
    let mut parser_open = true;
    while ending.end.is_none() {
        let latest = *feed.progress.borrow_and_update();
        let changed = latest.is_some() && latest != sent;
        tokio::select! {
            biased;
            end = &mut ending.receiver => match end {
                Ok(end) => {
                    ending.end = Some(end);
                    break;
                }
                Err(_) => return Exit::Over,
            },
            () = client.closed() => return Exit::Disconnected,
            () = sleep_until(next_update), if changed => {}
            open = feed.progress.changed(), if !changed && parser_open => {
                parser_open = open.is_ok();
                continue;
            }
            () = sleep_until(next_sign_of_life), if !changed => {
                next_sign_of_life = Instant::now() + SIGN_OF_LIFE_INTERVAL;
                if !feed.activity.swap(false, Ordering::Relaxed) {
                    continue;
                }
            }
        }
        // Newer values may have arrived during the wait.
        let latest = *feed.progress.borrow_and_update();
        let request = update(&id, latest.filter(|_| latest != sent));
        next_update = Instant::now() + UPDATE_INTERVAL;
        next_sign_of_life = Instant::now() + SIGN_OF_LIFE_INTERVAL;
        match ending.limit(client.call(request, UPDATE_BUDGET)).await {
            None => return Exit::Over,
            Some(Ok(_)) => sent = latest,
            Some(Err(ClientError::Rejected { code, .. })) => match code {
                ErrorCode::RateLimited => next_update = Instant::now() + Duration::from_secs(1),
                ErrorCode::Invalid => sent = latest,
                // The user removed the card, or the app speaks another language.
                _ => return Exit::Over,
            },
            Some(Err(_)) => return Exit::Disconnected,
        }
    }
    if let Some(end) = ending.end.take() {
        finish(&mut client, id, feed, sent, end).await;
    }
    Exit::Over
}

async fn finish(
    client: &mut Client,
    id: String,
    feed: &mut Feed,
    sent: Option<Progress>,
    end: End,
) {
    // The parser closes its side after the last byte.
    let parsed = async { while feed.progress.changed().await.is_ok() {} };
    let _ = timeout_at(end.deadline - SEND_RESERVE, parsed).await;
    let latest = *feed.progress.borrow();
    let messages = async {
        if latest.is_some() && latest != sent {
            let rejected = client.call(update(&id, latest), FINISH_BUDGET).await;
            if !matches!(rejected, Ok(_) | Err(ClientError::Rejected { .. })) {
                return;
            }
        }
        let request = Request::Finish(FinishTask {
            id,
            outcome: end.outcome,
            message: end.message,
        });
        let _ = client.call(request, FINISH_BUDGET).await;
    };
    let _ = timeout_at(end.deadline, messages).await;
}

fn update(id: &str, progress: Option<Progress>) -> Request {
    let mut update = UpdateTask {
        id: id.to_owned(),
        ..UpdateTask::default()
    };
    match progress {
        Some(Progress::Percent { value }) => update.percent = Some(value),
        Some(Progress::Steps { current, total }) => {
            update.current = Some(current);
            update.total = Some(total);
        }
        Some(Progress::Unknown) | None => {}
    }
    Request::Update(update)
}
