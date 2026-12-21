//! Events for every connected manager that aren't tied to one connection: alerts, chat, schedule changes.

use satellite_proto::Event;
use std::sync::OnceLock;
use tokio::sync::broadcast;

fn chan() -> &'static broadcast::Sender<Event> {
    static C: OnceLock<broadcast::Sender<Event>> = OnceLock::new();
    C.get_or_init(|| broadcast::channel(64).0)
}

pub fn send(ev: Event) {
    let _ = chan().send(ev);
}

pub fn subscribe() -> broadcast::Receiver<Event> {
    chan().subscribe()
}
