//! The real client library against the server. One test, because it sets the environment.

use std::time::Duration;

use barwren_app::hub::Hub;
use barwren_app::server;
use barwren_protocol::client::Client;
use barwren_protocol::{
    FinishTask, Lifetime, Outcome, Request, Response, Source, StartTask, UpdateTask, limits, pipe,
};

const BUDGET: Duration = Duration::from_secs(5);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn twenty_clients_at_the_same_time() {
    // SAFETY: no other thread of this test binary uses the environment.
    unsafe { std::env::set_var(pipe::TEST_PIPE_ENV, format!("many-{}", std::process::id())) };
    let store = Hub::new();
    let _server = server::spawn(store.clone(), pipe::pipe_name().unwrap()).unwrap();

    let clients = (0..20).map(|number| {
        tokio::spawn(async move {
            let mut client = Client::connect(BUDGET).await.unwrap();
            let start = Request::Start(StartTask {
                title: format!("Job {number}"),
                source: Source::ClaudeCode,
                lifetime: Lifetime::Process,
                project: Some("BarWren".into()),
                step: None,
                total: Some(40),
                elapsed_ms: 0,
            });
            let Response::Started { id } = client.call(start, BUDGET).await.unwrap() else {
                panic!()
            };
            for current in 1..=40 {
                let update = Request::Update(UpdateTask {
                    id: id.clone(),
                    current: Some(current),
                    ..UpdateTask::default()
                });
                let response = client.call(update, BUDGET).await.unwrap();
                assert_eq!(response, Response::Ok);
            }
            let finish = Request::Finish(FinishTask {
                id: id.clone(),
                outcome: Outcome::Success,
                message: None,
            });
            assert_eq!(client.call(finish, BUDGET).await.unwrap(), Response::Ok);
            id
        })
    });
    let mut ids = Vec::new();
    for client in clients.collect::<Vec<_>>() {
        ids.push(client.await.unwrap());
    }
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 20);
    assert_eq!(store.access(|store, _| store.running()), 0);

    // With the budget that the command line tool really uses.
    let mut client = Client::connect(limits::CONNECT_BUDGET).await.unwrap();
    client
        .call(Request::List, limits::CONNECT_BUDGET)
        .await
        .unwrap();
}
