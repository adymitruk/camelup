//! `/api/stream` plumbing.
//!
//! Wire format (see `docs/API.md`):
//!
//! ```text
//! event: hello
//! data: {"seq":12}
//!
//! event: event
//! data: {…StoredEvent…}
//!
//! : keep-alive
//! ```
//!
//! `hello` always comes first, then every stored event after `since`, then live
//! events from the room's broadcast channel. A subscriber that falls too far
//! behind just skips ahead (it can re-fetch `/api/events?since=`), and `seq`
//! de-duplication makes the replay/live handover idempotent.

use std::convert::Infallible;
use std::time::Duration;

use axum::response::sse::{Event, KeepAlive, Sse};
use futures::stream::{self, Stream, StreamExt};
use serde_json::json;
use tokio::sync::broadcast;

use crate::store::StoredEvent;

/// Keep-alive comment cadence required by the contract.
pub const KEEPALIVE_SECS: u64 = 15;

fn encode(event: &StoredEvent) -> Event {
    let data = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_string());
    Event::default().event("event").data(data)
}

fn hello(seq: u64) -> Event {
    Event::default().event("hello").data(json!({ "seq": seq }).to_string())
}

/// Live tail: broadcast events with `seq > after`, in order, skipping lagged
/// batches. Ends when the room's sender is dropped (process shutdown).
pub fn live(
    receiver: broadcast::Receiver<StoredEvent>,
    after: u64,
) -> impl Stream<Item = Result<Event, Infallible>> {
    stream::unfold((receiver, after), |(mut receiver, mut last)| async move {
        loop {
            match receiver.recv().await {
                Ok(event) => {
                    if event.seq <= last {
                        continue;
                    }
                    last = event.seq;
                    return Some((Ok(encode(&event)), (receiver, last)));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    })
}

/// `hello` → stored replay after `since` → live tail.
pub fn room_stream(
    stored: Vec<StoredEvent>,
    hello_seq: u64,
    receiver: broadcast::Receiver<StoredEvent>,
    since: u64,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let last_sent = stored.last().map(|event| event.seq).unwrap_or(since);
    let head = stream::once(async move { Ok::<Event, Infallible>(hello(hello_seq)) });
    let replay = stream::iter(
        stored
            .into_iter()
            .map(|event| Ok::<Event, Infallible>(encode(&event)))
            .collect::<Vec<_>>(),
    );

    Sse::new(head.chain(replay).chain(live(receiver, last_sent))).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(KEEPALIVE_SECS))
            .text("keep-alive"),
    )
}
