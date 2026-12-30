//! `barwren demo`: example cards for a first look and for screenshots.

use std::process::ExitCode;
use std::time::Duration;

use barwren_protocol::client::{Client, ClientError};
use barwren_protocol::{
    FinishTask, Lifetime, Outcome, Request, Response, Source, StartTask, UpdateTask, limits,
};
use tokio::time::sleep;

const CALL_BUDGET: Duration = Duration::from_secs(2);

const LANGUAGES: [&str; 15] = [
    "German", "French", "Spanish", "Italian", "Dutch", "Polish", "Swedish", "Danish", "Finnish",
    "Czech", "Turkish", "Japanese", "Korean", "Hindi", "Arabic",
];

pub async fn run(hold: Option<Duration>) -> ExitCode {
    let result = tokio::try_join!(
        render(hold),
        translate(hold),
        build(hold),
        export_that_fails(),
    );
    match result {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("barwren: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn render(hold: Option<Duration>) -> Result<(), ClientError> {
    let mut card = Card::start(
        "Render intro video",
        "launch-video",
        Source::ClaudeCode,
        None,
        192_000,
    )
    .await?;
    if let Some(hold) = hold {
        card.percent(64.0).await?;
        sleep(hold).await;
    } else {
        for percent in 0..=100 {
            card.percent(f64::from(percent)).await?;
            sleep(Duration::from_millis(220)).await;
        }
    }
    card.finish(Outcome::Success, None).await
}

async fn translate(hold: Option<Duration>) -> Result<(), ClientError> {
    let total = LANGUAGES.len() as u64;
    let mut card = Card::start(
        "Translate listings",
        "etsy-shop",
        Source::Codex,
        Some(total),
        74_000,
    )
    .await?;
    if let Some(hold) = hold {
        card.step(6, total, LANGUAGES[6]).await?;
        sleep(hold).await;
    } else {
        for (done, language) in LANGUAGES.iter().enumerate() {
            card.step(done as u64, total, language).await?;
            sleep(Duration::from_millis(1_600)).await;
        }
    }
    card.finish(Outcome::Success, None).await
}

async fn build(hold: Option<Duration>) -> Result<(), ClientError> {
    let mut card = Card::start("Build project", "web-app", Source::Other, None, 0).await?;
    sleep(hold.unwrap_or(Duration::from_secs(18))).await;
    card.finish(Outcome::Success, None).await
}

async fn export_that_fails() -> Result<(), ClientError> {
    let mut card = Card::start(
        "Export product photos",
        "photo-tools",
        Source::ClaudeCode,
        Some(40),
        0,
    )
    .await?;
    for done in 0..14 {
        card.step(done, 40, &format!("photo-{:02}.png", done + 1))
            .await?;
        sleep(Duration::from_millis(500)).await;
    }
    card.finish(Outcome::Failure, Some("Disk full")).await
}

/// Lives as long as its connection, so Ctrl+C removes every card.
struct Card {
    client: Client,
    id: String,
}

impl Card {
    async fn start(
        title: &str,
        project: &str,
        source: Source,
        total: Option<u64>,
        elapsed_ms: u64,
    ) -> Result<Self, ClientError> {
        let mut client = Client::connect(limits::CONNECT_BUDGET).await?;
        let request = Request::Start(StartTask {
            title: title.into(),
            source,
            lifetime: Lifetime::Process,
            project: Some(project.into()),
            step: None,
            total,
            elapsed_ms,
        });
        match client.call(request, CALL_BUDGET).await? {
            Response::Started { id } => Ok(Self { client, id }),
            _ => Err(ClientError::Io(std::io::ErrorKind::InvalidData.into())),
        }
    }

    async fn percent(&mut self, percent: f64) -> Result<(), ClientError> {
        self.update(UpdateTask {
            percent: Some(percent),
            ..UpdateTask::default()
        })
        .await
    }

    async fn step(&mut self, current: u64, total: u64, step: &str) -> Result<(), ClientError> {
        self.update(UpdateTask {
            current: Some(current),
            total: Some(total),
            step: Some(step.into()),
            ..UpdateTask::default()
        })
        .await
    }

    async fn update(&mut self, update: UpdateTask) -> Result<(), ClientError> {
        let request = Request::Update(UpdateTask {
            id: self.id.clone(),
            ..update
        });
        self.client.call(request, CALL_BUDGET).await.map(drop)
    }

    async fn finish(&mut self, outcome: Outcome, message: Option<&str>) -> Result<(), ClientError> {
        let request = Request::Finish(FinishTask {
            id: self.id.clone(),
            outcome,
            message: message.map(Into::into),
        });
        self.client.call(request, CALL_BUDGET).await.map(drop)
    }
}
