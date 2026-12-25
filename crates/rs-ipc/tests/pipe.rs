//! Real named pipes between a server thread and clients in this process.

#![allow(clippy::unwrap_used)]

use std::{sync::mpsc, time::Duration};

use rs_ipc::{
    IpcError,
    client::{self, Client, ClientEvent},
    protocol::{Component, Event, Request, RunMode},
    server::{Server, ServerEvent},
};

const TIMEOUT: Duration = Duration::from_secs(5);

fn name(test: &str) -> String {
    format!(r"\\.\pipe\rs-shell-test-{}-{test}", std::process::id())
}

fn start(name: &str) -> (Server, mpsc::Receiver<ServerEvent>) {
    let (sender, receiver) = mpsc::channel();
    let server = Server::start(name, move |event| drop(sender.send(event))).unwrap();
    (server, receiver)
}

#[test]
fn both_directions_work_while_a_read_is_pending() {
    let name = name("duplex");
    let (server, server_events) = start(&name);
    let (sender, events) = mpsc::channel();
    let client =
        Client::start(&name, Component::Bar, move |event| drop(sender.send(event))).unwrap();

    let Ok(ServerEvent::Message { client: id, pid, request }) = server_events.recv_timeout(TIMEOUT)
    else {
        panic!("no hello")
    };
    assert_eq!(pid, std::process::id());
    assert!(matches!(request, Request::Hello { component: Component::Bar, .. }));

    for _ in 0..200 {
        server.send(id, Event::Ping).unwrap();
        assert!(matches!(events.recv_timeout(TIMEOUT).unwrap(), ClientEvent::Event(Event::Ping)));
        client.send(Request::Pong).unwrap();
        assert!(matches!(
            server_events.recv_timeout(TIMEOUT).unwrap(),
            ServerEvent::Message { request: Request::Pong, .. }
        ));
    }

    client.send(Request::GetStatus).unwrap();
    drop(client); // must flush the queued request first
    assert!(matches!(
        server_events.recv_timeout(TIMEOUT).unwrap(),
        ServerEvent::Message { request: Request::GetStatus, .. }
    ));
    assert!(matches!(
        server_events.recv_timeout(TIMEOUT).unwrap(),
        ServerEvent::Disconnected { .. }
    ));
}

#[test]
fn one_shot_request() {
    let name = name("oneshot");
    let (server, events) = start(&name);
    std::thread::spawn(move || {
        while let Ok(event) = events.recv() {
            if let ServerEvent::Message { client, request, .. } = event {
                let reply = match request {
                    Request::Hello { .. } => Event::Welcome { mode: RunMode::DryRun },
                    _ => Event::Ack,
                };
                server.send(client, reply).unwrap();
            }
        }
    });
    let reply = client::request(&name, &Request::ReloadConfig, TIMEOUT).unwrap();
    assert_eq!(reply.event, Event::Ack);
    assert_eq!(reply.server_pid, std::process::id());
}

#[test]
fn second_server_is_refused_and_missing_server_is_reported() {
    let name = name("single");
    let missing = client::request(&name, &Request::GetStatus, TIMEOUT);
    assert!(matches!(missing, Err(IpcError::Disconnected)));
    let _first = start(&name);
    assert!(matches!(Server::start(&name, |_| {}), Err(IpcError::AlreadyRunning)));
}
