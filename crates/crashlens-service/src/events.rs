//! Windows Event Log reader thread (Phase 3).
//!
//! One pull subscription per catalog channel, sharing one signal event.
//! The thread blocks on `[stop, signal]`; when woken it drains every
//! subscription in batches. Each batch is submitted together with the
//! channel bookmark after it (one atomic record), so the stored bookmark
//! never passes an event that was not stored.
//!
//! If a batch is dropped (writer queue full), the subscription is reopened
//! after the last bookmark that was accepted, so the dropped events are
//! read again (duplicates are ignored by the database).

use crashlens_collector::eventlog::{channel_query, parse_event_xml};
use crashlens_core::time::UtcMillis;
use crashlens_platform_windows::eventlog::{wait_any, Bookmark, StartAt, Subscription, WaitEvent, Wake, MAX_BATCH};
use crashlens_platform_windows::service::StopSignal;
use crashlens_storage::records::{EventBookmarkRow, WindowsEventBatch, WindowsEventRow};
use crashlens_storage::{Record, SubmitOutcome, WriterHandle};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Counters shown in status output.
#[derive(Debug, Default)]
pub struct EventStats {
    pub stored: AtomicU64,
    pub skipped_unwatched: AtomicU64,
    pub parse_errors: AtomicU64,
    pub dropped_batches: AtomicU64,
}

/// Where each channel starts.
pub struct ChannelStart {
    pub channel: &'static str,
    /// Saved bookmark XML, if the channel was read before.
    pub bookmark: Option<String>,
}

struct Channel {
    name: &'static str,
    query: String,
    subscription: Option<Subscription>,
    bookmark: Bookmark,
    /// Bookmark XML of the last batch the writer accepted.
    accepted: Option<String>,
}

fn open(ch: &mut Channel, signal: &WaitEvent) {
    let start = match &ch.accepted {
        Some(xml) => StartAt::AfterBookmark(xml),
        None => StartAt::Oldest,
    };
    ch.subscription = match Subscription::open(&ch.query, start, signal) {
        Ok(s) => Some(s),
        Err(e) if e.is_channel_not_found() => {
            tracing::warn!(channel = ch.name, "event channel not found on this machine");
            None
        }
        Err(e) => {
            tracing::warn!(channel = ch.name, error = %e, "event subscription failed");
            None
        }
    };
    ch.bookmark = match ch.accepted.as_deref().map(|x| Bookmark::new(Some(x))) {
        Some(Ok(b)) => b,
        _ => match Bookmark::new(None) {
            Ok(b) => b,
            Err(_) => return,
        },
    };
}

/// Converts and submits one batch. Returns false if it was dropped.
fn submit(writer: &WriterHandle, ch: &mut Channel, raw: Vec<String>, stats: &EventStats) -> bool {
    let now = UtcMillis::now();
    let mut events = Vec::with_capacity(raw.len());
    let mut last_record = None;
    for xml in &raw {
        match parse_event_xml(xml) {
            Ok(e) => {
                last_record = Some(e.record_id);
                let Some(watched) = e.watched() else {
                    stats.skipped_unwatched.fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                events.push(WindowsEventRow {
                    channel: e.channel.clone(),
                    provider: e.provider.clone(),
                    event_id: e.event_id,
                    record_id: e.record_id,
                    level: e.level,
                    time_created: e.time_created,
                    category: Some(watched.category.as_str().to_owned()),
                    data_json: e.data_json(),
                    ingested: now,
                });
            }
            Err(err) => {
                stats.parse_errors.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(channel = ch.name, error = %err, "event could not be parsed; skipped");
            }
        }
    }
    let bookmark_xml = ch.bookmark.to_xml().ok();
    let count = events.len() as u64;
    let batch = WindowsEventBatch {
        events,
        bookmark: bookmark_xml.clone().map(|xml| EventBookmarkRow {
            channel: ch.name.to_owned(),
            bookmark_xml: xml,
            last_record_id: last_record,
            ts: now,
        }),
    };
    match writer.submit(Record::WindowsEvents(batch)) {
        SubmitOutcome::Queued | SubmitOutcome::SavedToEmergencyLog => {
            stats.stored.fetch_add(count, Ordering::Relaxed);
            if bookmark_xml.is_some() {
                ch.accepted = bookmark_xml;
            }
            true
        }
        SubmitOutcome::Dropped | SubmitOutcome::Lost => {
            stats.dropped_batches.fetch_add(1, Ordering::Relaxed);
            false
        }
    }
}

/// Runs until `stop` is set.
pub fn run(writer: WriterHandle, starts: Vec<ChannelStart>, backfill_days: u32, stop: Arc<StopSignal>, stats: Arc<EventStats>) {
    let signal = match WaitEvent::new() {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(error = %e, "event reader cannot create its signal event");
            return;
        }
    };
    let horizon = (backfill_days > 0).then(|| u64::from(backfill_days) * 86_400_000);
    let mut channels: Vec<Channel> = Vec::new();
    for s in starts {
        let since = if s.bookmark.is_some() { None } else { horizon };
        let Some(query) = channel_query(s.channel, since) else { continue };
        let Ok(bookmark) = Bookmark::new(None) else { continue };
        let mut ch = Channel { name: s.channel, query, subscription: None, bookmark, accepted: s.bookmark };
        if backfill_days == 0 && ch.accepted.is_none() {
            // Only new events: start at the end of the log.
            ch.subscription = Subscription::open(&ch.query, StartAt::Future, &signal).ok();
        } else {
            open(&mut ch, &signal);
        }
        channels.push(ch);
    }
    // Existing records are available right away; drain once at start.
    signal.set();
    loop {
        match wait_any(&[stop.event(), &signal], Some(Duration::from_secs(3600))) {
            Ok(Wake::Signaled(0)) => break,
            Ok(_) => {}
            Err(e) => {
                tracing::error!(error = %e, "event reader wait failed; stopping the reader");
                break;
            }
        }
        // Reset before draining so a signal that arrives meanwhile is kept.
        signal.reset();
        let mut dropped = false;
        for ch in &mut channels {
            if ch.subscription.is_none() {
                open(ch, &signal);
            }
            loop {
                if stop.is_requested() {
                    return;
                }
                let Some(sub) = ch.subscription.as_mut() else { break };
                let raw = match sub.next_batch(MAX_BATCH, &mut ch.bookmark) {
                    Ok(r) if r.is_empty() => break,
                    Ok(r) => r.into_iter().map(|e| e.xml).collect::<Vec<_>>(),
                    Err(e) => {
                        tracing::warn!(channel = ch.name, error = %e, "reading events failed; resubscribing");
                        ch.subscription = None;
                        break;
                    }
                };
                if !submit(&writer, ch, raw, &stats) {
                    // Read the dropped events again later, from the last
                    // accepted bookmark.
                    ch.subscription = None;
                    dropped = true;
                    break;
                }
            }
        }
        if dropped {
            // The writer queue was full: back off, then read again.
            if let Ok(Wake::Signaled(0)) = wait_any(&[stop.event()], Some(Duration::from_secs(5))) {
                break;
            }
            signal.set();
        }
    }
}
