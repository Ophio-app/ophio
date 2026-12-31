// SPDX-License-Identifier: Apache-2.0
use crate::{
    Error, Result,
    error::invalid,
    person_only,
    server::{ServerDeps, current_caller},
    started::Origin,
    wire::{self, Wire},
};
use axum::extract::ws::Message;
use futures_util::StreamExt;
use protocol::{
    ClientFrame, Command, CommandEnvelope, CommandReceipt, ErrorCode, Event, EventEnvelope,
    ProtocolError, Query, QueryEnvelope, QueryResult, ReceiptStatus, ServerFrame, fast_load,
    time::Timestamp,
};
use services::api::{Backlog, Caller, Outbound};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

struct AbortTask(JoinHandle<()>);
impl AbortTask {
    async fn stop(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}
impl Drop for AbortTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}
/// One frame of a subscription, encoded where it was read so that the writer
/// only writes.
struct EventFrame {
    generation: u64,
    /// Where the phone stands once it has this frame.
    seq: Option<u64>,
    /// `None` for an event larger than a frame.
    message: Option<Message>,
}
type Failure = Option<(u64, ProtocolError)>;

/// Journal entries read at a time while replaying a backlog.
const BACKLOG_PAGE: usize = 256;
/// How often a connected device's last-seen time is refreshed.
pub(crate) const SEEN_EVERY: std::time::Duration = std::time::Duration::from_secs(60);
/// Commands run one at a time, with at most this many waiting; as many queries
/// may wait for one of the [`QUERIES`] that run together.
// Leave room for the app's burst of history reads after reconnect.
const REQUEST_QUEUE: usize = 128;
/// Queries of one connection answered at the same time.
const QUERIES: usize = 8;
/// An answer of more bytes than this leaves after the smaller ones that are
/// ready, so a page somebody tapped isn't held up by a list in the background.
const LARGE_ANSWER: usize = 32 * 1024;

struct QueuedCommand {
    command: Arc<CommandEnvelope>,
    received: Timestamp,
}
struct QueuedQuery {
    query: QueryEnvelope,
    /// What it waits for.
    after: Before,
}
/// How much of a connection's earlier work there is, or how much is done.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Before {
    /// Queued commands: a phone reads what it wrote.
    commands: u64,
    /// Queries for the lists as a whole. What is asked after one is never
    /// older than it, so a phone can show both without missing what was
    /// written in between.
    lists: u64,
}
/// Whether a query reads the lists a phone builds everything else on.
fn reads_lists(query: &Query) -> bool {
    matches!(query, Query::Snapshot { .. } | Query::Resume { .. })
}

// Bounded by the command queue plus its one active worker. Matching retries
// share the original response by command ID, with no extra slots or waiters.
type PendingCommands = Mutex<HashMap<protocol::CommandId, Arc<CommandEnvelope>>>;

async fn pending_retry(
    commands: &PendingCommands,
    priority: &mpsc::Sender<Message>,
    command: &CommandEnvelope,
) -> Result<bool> {
    let original = commands
        .lock()
        .map_err(|_| invalid("pending commands unavailable"))?
        .get(&command.command_id)
        .cloned();
    let Some(original) = original else {
        return Ok(false);
    };
    if !original.matches_request(command) {
        // Do not journal a rejection against the original pending identity.
        reply(
            priority,
            ServerFrame::Receipt(protocol::CommandReceipt {
                command_id: command.command_id,
                status: protocol::ReceiptStatus::Rejected,
                seq: None,
                result: None,
                error: Some(ProtocolError::new(
                    ErrorCode::Conflict,
                    "Command id is already bound to another request",
                )),
            }),
        )
        .await?;
    }
    Ok(true)
}

/// These commands admit an intervention without preparing files. The hub still
/// checks authorization, command identity and revisions, then runs the effect.
fn intervention(command: &Command) -> bool {
    matches!(
        command,
        Command::StopTask { .. }
            | Command::StopChild { .. }
            | Command::StopObservedSession { .. }
            | Command::PauseInput { .. }
            | Command::RequestHumanLease { .. }
            | Command::ReleaseLease { .. }
            | Command::TakeOver { .. }
            | Command::ReturnToAgent { .. }
            | Command::StartPrivateStep { .. }
            | Command::EndPrivateStep { .. }
            | Command::WithdrawObservation { .. }
            | Command::LockDesktop
    )
}

async fn reply(priority: &mpsc::Sender<Message>, response: ServerFrame) -> Result<()> {
    let message = match response {
        ServerFrame::QueryResult(result) => wire::query_result(result)?,
        response => wire::json(&response)?,
    };
    priority.send(message).await.map_err(|_| Error::Closed)
}

fn queue_full() -> ProtocolError {
    ProtocolError::new(
        ErrorCode::LimitExceeded,
        "The computer is busy, so this wasn't done. Try again in a moment.",
    )
}

/// Queues a command, or refuses it when too many wait: reading interventions
/// and heartbeats never stops for queue space. Says whether it was queued.
async fn enqueue_command(
    deps: &ServerDeps,
    caller: &Caller,
    requests: &mpsc::Sender<QueuedCommand>,
    commands: &PendingCommands,
    priority: &mpsc::Sender<Message>,
    command: Arc<CommandEnvelope>,
) -> Result<bool> {
    let queued = QueuedCommand {
        command: command.clone(),
        received: deps.clock.now(),
    };
    if requests.try_send(queued).is_err() {
        let refused = (deps.hub)
            .reject_command(caller, (*command).clone(), queue_full())
            .await;
        reply(priority, ServerFrame::Receipt(refused)).await?;
        return Ok(false);
    }
    commands
        .lock()
        .map_err(|_| invalid("pending commands unavailable"))?
        .insert(command.command_id, command);
    Ok(true)
}

/// Where a connection's query answers go, and how.
#[derive(Clone)]
struct Answers {
    small: mpsc::Sender<Message>,
    large: mpsc::Sender<Message>,
    deflate: bool,
}

/// Answers one query once what it waits for is done.
async fn answer(
    deps: ServerDeps,
    caller: Caller,
    asked: QueuedQuery,
    done: watch::Sender<Before>,
    answers: Answers,
    started: bool,
) -> Result<()> {
    done.subscribe()
        .wait_for(|done| done.commands >= asked.after.commands && done.lists >= asked.after.lists)
        .await
        .map_err(|_| Error::Closed)?;
    // Recheck at execution: this request may have waited behind I/O.
    let caller = current_caller(&deps, &caller).await?;
    let QueryEnvelope { query_id, query } = asked.query;
    let lists = reads_lists(&query);
    let result = routed_query(&*deps.hub, &caller, query, started).await;
    if lists {
        // Read, or refused: either way nothing has to wait for it any longer.
        done.send_modify(|done| done.lists += 1);
    }
    let message = wire::query_result(QueryResult { query_id, result })?;
    let message = wire::packed(message, answers.deflate).await;
    let queue = if wire::len(&message) > LARGE_ANSWER {
        &answers.large
    } else {
        &answers.small
    };
    queue.send(message).await.map_err(|_| Error::Closed)
}

/// A command over this connection. One asked from inside a run (Ophio's own
/// command line, `started`) is refused when it would read or change what the
/// person disabled in Ophio.
pub(crate) async fn routed_command(
    hub: &dyn services::Hub,
    caller: &Caller,
    command: protocol::command::CommandEnvelope,
    received: protocol::time::Timestamp,
    started: bool,
) -> protocol::command::CommandReceipt {
    let refused = match started {
        true => hub.agent_refusal(&command.body).await,
        false => None,
    };
    match refused {
        Some(error) => hub.reject_command(caller, command, error).await,
        None => hub.submit_received(caller, command, received).await,
    }
}

/// A query over this connection. One asked from inside a run is answered
/// with what the person disabled in Ophio left out.
pub(crate) async fn routed_query(
    hub: &dyn services::Hub,
    caller: &Caller,
    query: Query,
    started: bool,
) -> std::result::Result<protocol::QueryData, ProtocolError> {
    match started {
        true => hub.agent_query(caller, query).await,
        false => hub.query(caller, query).await,
    }
}

/// Why a request that only the person may make, `what`, is refused from
/// `origin`: always from an agent or a program Ophio started, and from the
/// person's own terminal while an agent holds a display's input, since the
/// agent could be the one typing there.
async fn person_only_refusal(
    deps: &ServerDeps,
    origin: Origin,
    what: Option<&'static str>,
) -> Option<ProtocolError> {
    let what = what?;
    if origin.needs_person_only_guard() {
        return Some(person_only::refusal(what, origin));
    }
    (origin == Origin::Owner && deps.hub.agent_drives_screen().await)
        .then(|| person_only::screen_refusal(what))
}

/// The event pump never waits for the socket or the command receiver. A full
/// queue closes with a typed resubscription cursor rather than losing events,
/// except for a phone that reads briefly: its pump waits, and what it falls
/// behind on is caught up without the states in between.
/// Replies wait their turn instead: a phone that asks many things at once while
/// it reads slowly has only [`QUERIES`] of them worked on, and one that stops
/// reading meets the write timeout.
pub(crate) async fn run(
    wire: &mut Wire,
    deps: &ServerDeps,
    caller: Caller,
    shutdown: &CancellationToken,
    origin: Origin,
    deflate: bool,
) -> Result<()> {
    let local = origin.is_local();
    let started = origin.is_started();
    let person_only_guard = origin.needs_person_only_guard();
    let screen_guard = origin == Origin::Owner;
    let (priority, mut urgent) = mpsc::channel::<Message>(32);
    // One waits here while another is written; the rest wait unencoded or
    // hold one of the few query slots.
    let (large, mut large_answers) = mpsc::channel::<Message>(1);
    let answers = Answers {
        small: priority.clone(),
        large,
        deflate,
    };
    let (requests, mut pending) = mpsc::channel::<QueuedCommand>(REQUEST_QUEUE);
    let (questions, mut asked) = mpsc::channel::<QueuedQuery>(REQUEST_QUEUE);
    let (done, _) = watch::channel(Before::default());
    let commands = PendingCommands::default();
    let (events, mut event_rx) = mpsc::channel::<EventFrame>(deps.limits.event_queue);
    let (failure, mut failed) = watch::channel::<Failure>(None);
    let generation = Arc::new(AtomicU64::new(0));
    let sent_seq = Arc::new(AtomicU64::new(0));
    let reader = &mut wire.reader;
    let writer = &mut wire.writer;
    let mut subscription: Option<AbortTask> = None;
    let mut quit = false;
    let result = {
        let read = async {
            let mut last_seen = deps.clock.monotonic();
            // Marked once the connection's first requests are out of the way:
            // it is a write, and they would wait for the disk with it.
            let mut marked_seen = None;
            let mut queued = Before::default();
            let poll = deps.limits.revocation_poll;
            let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + poll, poll);
            loop {
                let message = tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => return Ok(()),
                    _ = ticker.tick() => {
                        let now = deps.clock.monotonic();
                        if !local && now.duration_since(last_seen) >= deps.limits.heartbeat { return Err(Error::Timeout); }
                        let current = current_caller(deps, &caller).await?;
                        if current.grants != caller.grants { return Err(ProtocolError::new(ErrorCode::PermissionDenied, "device grants changed; reconnect").into()); }
                        // A long-lived connection keeps its device's "last seen" current.
                        if let protocol::auth::Principal::Device { device_id } = &caller.principal
                            && marked_seen.is_none_or(|at| now.duration_since(at) >= SEEN_EVERY)
                        {
                            marked_seen = Some(now);
                            deps.hub.device_seen(device_id).await;
                        }
                        continue;
                    },
                    incoming = reader.next() => incoming.ok_or(Error::Closed)??,
                };
                last_seen = deps.clock.monotonic();
                match message {
                    Message::Close(_) => return Ok(()),
                    Message::Pong(_) => continue,
                    Message::Ping(bytes) => {
                        priority
                            .send(Message::Pong(bytes))
                            .await
                            .map_err(|_| Error::Closed)?;
                        continue;
                    }
                    Message::Binary(_) => return Err(invalid("control frames must be JSON")),
                    _ => {}
                }
                if local
                    && let Message::Text(text) = &message
                    && let Ok(request) = serde_json::from_str::<crate::local::OwnerRequest>(text)
                {
                    let what = person_only::owner_request(&request)
                        // Quitting stays the person's way out.
                        .filter(|_| {
                            person_only_guard
                                || !matches!(request, crate::local::OwnerRequest::Quit)
                        });
                    if let Some(refused) = person_only_refusal(deps, origin, what).await {
                        return Err(refused.into());
                    }
                    let response = match request {
                        crate::local::OwnerRequest::OpenPairing => {
                            // Replacing a window may end the person's pairing.
                            let what = "replace a pairing window that is already open";
                            let agent = if person_only_guard {
                                Some(person_only::refusal(what, origin))
                            } else if screen_guard && deps.hub.agent_drives_screen().await {
                                Some(person_only::screen_refusal(what))
                            } else {
                                None
                            };
                            crate::local::OwnerResponse::PairingOffer(
                                deps.open_pairing(agent).await?,
                            )
                        }
                        crate::local::OwnerRequest::WaitingPairing => {
                            crate::local::OwnerResponse::PairingWaiting(
                                deps.hub.waiting_pairing(&caller).await?,
                            )
                        }
                        crate::local::OwnerRequest::AnswerPairing { code, confirm } => {
                            crate::local::OwnerResponse::PairingAnswered(
                                deps.hub.answer_pairing(&caller, &code, confirm).await?,
                            )
                        }
                        crate::local::OwnerRequest::Quit => {
                            quit = true;
                            crate::local::OwnerResponse::Quitting
                        }
                        request => {
                            let owner = deps
                                .owner
                                .clone()
                                .ok_or(Error::Unsupported("Owner runtime is not configured"))?;
                            let (progress, mut updates) = mpsc::channel(16);
                            let cancel = CancellationToken::new();
                            let _cancel_on_disconnect = cancel.clone().drop_guard();
                            let token = cancel.clone();
                            let mut operation = tokio::spawn(async move {
                                owner.request_progress(request, progress, token).await
                            });
                            let mut progress_open = true;
                            loop {
                                tokio::select! {
                                    result = &mut operation => {
                                        // Drain queued progress before the terminal response. Keep
                                        // one reply slot reserved even if the owner reads slowly.
                                        while let Ok(update) = updates.try_recv() {
                                            if priority.capacity() > 1 { let _ = priority.try_send(wire::json(&update)?); }
                                        }
                                        break result.map_err(|_| invalid("Owner operation failed"))??;
                                    },
                                    update = updates.recv(), if progress_open => if let Some(update) = update {
                                        // Progress may be coalesced when the terminal is slow.
                                        if priority.capacity() > 1 { let _ = priority.try_send(wire::json(&update)?); }
                                    } else { progress_open = false; },
                                    _ = shutdown.cancelled() => { cancel.cancel(); let _ = operation.await; return Ok(()); },
                                    _ = reader.next() => { cancel.cancel(); let _ = operation.await; return Err(Error::Closed); },
                                }
                            }
                        }
                    };
                    priority
                        .send(wire::json(&response)?)
                        .await
                        .map_err(|_| Error::Closed)?;
                    if quit {
                        return Ok(());
                    }
                    continue;
                }
                let caller = current_caller(deps, &caller).await?;
                #[cfg(ophio_personal_signing)]
                if !local
                    && let protocol::auth::Principal::Device { device_id } = caller.principal
                    && let Some(log) = &deps.trouble
                    && let Message::Text(text) = &message
                    && log.receive(text, device_id, &*deps.clock, &priority)
                {
                    continue;
                }
                let frame: ClientFrame = wire::parse(message)?;
                // Some commands are the person's alone; others only where
                // they write, such as their templates folder.
                let person_only_command = match &frame {
                    ClientFrame::Command(command) if person_only_guard || screen_guard => {
                        let what = match person_only::command(&command.body) {
                            Some(what) => Some(what),
                            None => deps.hub.person_only_place(&command.body).await,
                        };
                        person_only_refusal(deps, origin, what).await
                    }
                    _ => None,
                };
                let person_only_query = match &frame {
                    ClientFrame::Query(query) => {
                        person_only_refusal(deps, origin, person_only::query(&query.query)).await
                    }
                    _ => None,
                };
                let response = match frame {
                    ClientFrame::Command(command) if person_only_command.is_some() => {
                        Some(ServerFrame::Receipt(CommandReceipt {
                            command_id: command.command_id,
                            status: ReceiptStatus::Rejected,
                            seq: None,
                            result: None,
                            error: person_only_command,
                        }))
                    }
                    ClientFrame::Query(query) if person_only_query.is_some() => {
                        Some(ServerFrame::QueryResult(QueryResult {
                            query_id: query.query_id,
                            result: Err(person_only_query.expect("checked query")),
                        }))
                    }
                    ClientFrame::Command(command)
                        if pending_retry(&commands, &priority, &command).await? =>
                    {
                        None
                    }
                    ClientFrame::Command(command) if intervention(&command.body) => Some(
                        ServerFrame::Receipt(deps.hub.submit(&caller, *command).await),
                    ),
                    ClientFrame::Command(command) => {
                        let command = Arc::from(command);
                        if enqueue_command(deps, &caller, &requests, &commands, &priority, command)
                            .await?
                        {
                            queued.commands += 1;
                        }
                        None
                    }
                    ClientFrame::Query(query) => {
                        let query_id = query.query_id;
                        let lists = reads_lists(&query.query);
                        let after = queued;
                        if questions.try_send(QueuedQuery { query, after }).is_ok() {
                            queued.lists += u64::from(lists);
                            None
                        } else {
                            Some(ServerFrame::QueryResult(QueryResult {
                                query_id,
                                result: Err(queue_full()),
                            }))
                        }
                    }
                    ClientFrame::Ping { nonce } => Some(ServerFrame::Pong { nonce }),
                    ClientFrame::Input(input) => {
                        Some(ServerFrame::InputAck(deps.hub.input(&caller, input).await))
                    }
                    ClientFrame::RenewLease {
                        lease_id,
                        generation,
                    } => {
                        match deps.hub.renew_lease(&caller, lease_id, generation).await {
                            // Renewals have no reply. The lease is still refused and
                            // input is checked separately, but a stale heartbeat
                            // must not drop unrelated requests on this connection.
                            Ok(()) => {}
                            Err(error) if error.code == ErrorCode::Expired => {}
                            Err(error) => return Err(error.into()),
                        }
                        None
                    }
                    ClientFrame::Subscribe(request) => {
                        if let Some(task) = subscription.take() {
                            task.stop().await;
                        }
                        let current = generation.fetch_add(1, Ordering::SeqCst) + 1;
                        sent_seq.store(request.after_seq.unwrap_or(0), Ordering::SeqCst);
                        let deps = deps.clone();
                        let events = events.clone();
                        let failure = failure.clone();
                        subscription = Some(AbortTask(tokio::spawn(async move {
                            if let Err(error) = event_pump(
                                &deps, &caller, request, current, events, started, deflate,
                            )
                            .await
                            {
                                failure.send_replace(Some((current, error.protocol())));
                            }
                        })));
                        None
                    }
                    ClientFrame::Hello(_) | ClientFrame::Authenticate(_) => {
                        return Err(invalid("connection already authenticated"));
                    }
                };
                if let Some(response) = response {
                    reply(&priority, response).await?;
                }
            }
        };
        let work = async {
            while let Some(QueuedCommand { command, received }) = pending.recv().await {
                // Recheck at execution: this request may have waited behind I/O.
                let caller = current_caller(deps, &caller).await?;
                let receipt =
                    routed_command(&*deps.hub, &caller, (*command).clone(), received, started)
                        .await;
                commands
                    .lock()
                    .map_err(|_| invalid("pending commands unavailable"))?
                    .remove(&command.command_id);
                reply(&priority, ServerFrame::Receipt(receipt)).await?;
                done.send_modify(|done| done.commands += 1);
            }
            Ok(())
        };
        let answer = async {
            // Dropped with the connection, which ends what is still running.
            let mut running = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    Some(ended) = running.join_next() => {
                        ended.map_err(|_| invalid("a query failed"))??;
                    }
                    query = asked.recv(), if running.len() < QUERIES => {
                        let Some(query) = query else { return Ok(()) };
                        running.spawn(answer(
                            deps.clone(),
                            caller.clone(),
                            query,
                            done.clone(),
                            answers.clone(),
                            started,
                        ));
                    }
                }
            }
        };
        let write = async {
            let mut closed_generation = None;
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => return Ok(()),
                    message = urgent.recv() => wire::send(writer, message.ok_or(Error::Closed)?, deps.limits.write).await?,
                    result = failed.changed() => {
                        result.map_err(|_| Error::Closed)?;
                        let failure = failed.borrow_and_update().clone();
                        if let Some((epoch, error)) = failure && epoch == generation.load(Ordering::SeqCst) && closed_generation != Some(epoch) {
                            closed_generation = Some(epoch);
                            wire::send_json(writer, &ServerFrame::SubscriptionClosed { after_seq: sent_seq.load(Ordering::SeqCst), reason: error }, deps.limits.write).await?;
                        }
                    },
                    message = large_answers.recv() => wire::send(writer, message.ok_or(Error::Closed)?, deps.limits.write).await?,
                    frame = event_rx.recv() => {
                        // Frames already queued go out in the same write, each
                        // still its own message, until something this loop takes
                        // first is waiting.
                        let mut next = frame.ok_or(Error::Closed)?;
                        let mut delivered = None;
                        loop {
                            let EventFrame { generation: epoch, seq, message } = next;
                            if epoch == generation.load(Ordering::SeqCst) && closed_generation != Some(epoch) {
                                let message = match message {
                                    Some(message) => message,
                                    // A journal can hold an event recorded before its
                                    // text was bounded. It can never be sent, so the
                                    // phone reloads a snapshot past it rather than
                                    // reconnecting into it until retention drops it.
                                    None => {
                                        closed_generation = Some(epoch);
                                        let requested_from = delivered.filter(|(e, _)| *e == epoch).map_or_else(|| sent_seq.load(Ordering::SeqCst), |(_, seq)| seq);
                                        wire::json(&ServerFrame::JournalGap { requested_from, oldest_retained: seq.unwrap_or(requested_from) + 1 })?
                                    }
                                };
                                wire::feed(writer, message, deps.limits.write).await?;
                                if let Some(seq) = seq && closed_generation != Some(epoch) { delivered = Some((epoch, seq)); }
                            }
                            if shutdown.is_cancelled() || !urgent.is_empty() || !large_answers.is_empty() || failed.has_changed().unwrap_or(true) { break; }
                            let Ok(queued) = event_rx.try_recv() else { break };
                            next = queued;
                        }
                        wire::flush(writer, deps.limits.write).await?;
                        if let Some((epoch, seq)) = delivered && epoch == generation.load(Ordering::SeqCst) { sent_seq.store(seq, Ordering::SeqCst); }
                    },
                }
            }
        };
        // Keep request execution scoped to the connection. Disconnect, revocation,
        // shutdown or a failed writer drops both queued and unfinished requests.
        tokio::select! { result = read => result, result = write => result, result = work => result, result = answer => result }
    };
    if let Some(task) = subscription.take() {
        task.stop().await;
    }
    if quit {
        // The answer goes out first: stopping closes this connection.
        while let Ok(message) = urgent.try_recv() {
            if wire::send(writer, message, deps.limits.write)
                .await
                .is_err()
            {
                break;
            }
        }
        shutdown.cancel();
    }
    result
}

/// Which event feed a connection reads. One opened from inside a run reads
/// the agent feed, which withholds the owner's report inbox, even when it
/// holds the owner's credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EventFeed {
    Owner,
    Agent,
}
fn event_feed(started: bool) -> EventFeed {
    if started {
        EventFeed::Agent
    } else {
        EventFeed::Owner
    }
}

/// Sends one subscription's frames to the connection's writer.
struct Pump {
    output: mpsc::Sender<EventFrame>,
    generation: u64,
    deflate: bool,
    brief: bool,
}
impl Pump {
    async fn event(&self, event: &EventEnvelope) -> Result<()> {
        /// `ServerFrame::Event` around a borrowed event.
        #[derive(serde::Serialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum Frame<'a> {
            Event(&'a EventEnvelope),
        }
        let brief = match &event.event {
            Event::TimelineAppended { .. } if self.brief => Some(shortened(event)),
            _ => None,
        };
        let message = wire::fitted(&Frame::Event(brief.as_ref().unwrap_or(event)))?;
        let message = match message {
            Some(message) => Some(wire::packed(message, self.deflate).await),
            None => None,
        };
        self.send(Some(event.seq), message).await
    }
    async fn frame(&self, frame: ServerFrame) -> Result<()> {
        let seq = match &frame {
            ServerFrame::CaughtUp { head } => Some(*head),
            _ => None,
        };
        self.send(seq, Some(wire::json(&frame)?)).await
    }
    async fn send(&self, seq: Option<u64>, message: Option<Message>) -> Result<()> {
        let frame = EventFrame {
            generation: self.generation,
            seq,
            message,
        };
        if self.brief {
            return self.output.send(frame).await.map_err(|_| Error::Closed);
        }
        self.output.try_send(frame).map_err(|_| {
            ProtocolError::new(
                ErrorCode::LimitExceeded,
                "event consumer fell behind; resubscribe from the delivered cursor",
            )
            .into()
        })
    }
}

/// `event` with its step as `Query::TimelineBrief` carries it.
fn shortened(event: &EventEnvelope) -> EventEnvelope {
    let mut event = event.clone();
    if let Event::TimelineAppended { item, .. } = &mut event.event {
        fast_load::shorten(item);
    }
    event
}

async fn event_pump(
    deps: &ServerDeps,
    caller: &Caller,
    request: protocol::Subscribe,
    generation: u64,
    output: mpsc::Sender<EventFrame>,
    started: bool,
    deflate: bool,
) -> Result<()> {
    let mut after = request.after_seq;
    // Older apps can't open these notices and shouldn't count them either.
    let sent = |event: &EventEnvelope| match &event.event {
        Event::AttentionUpserted { item } if item.schedule_digest => {
            request.schedule_digest && !started
        }
        Event::AttentionUpserted { item } if item.account_id.is_some() => request.account_items,
        _ => true,
    };
    let pump = Pump {
        output,
        generation,
        deflate,
        brief: request.brief,
    };
    loop {
        // Attach to live events at the head, then replay the backlog up to it
        // a page at a time. A resubscription after an overflow reads only the
        // page it can send, never the whole remaining history.
        let feed = event_feed(started);
        let mut subscription = match feed {
            EventFeed::Agent => deps.hub.agent_subscribe(caller, None).await?,
            EventFeed::Owner => deps.hub.subscribe(caller, None).await?,
        };
        if let Some(mut cursor) = after {
            let head = subscription.head;
            let mut last = cursor;
            // Fixed for the whole replay: a record's latest change by `head`
            // is sent even if a later one is already on its way.
            let superseded = if request.brief {
                Some(deps.hub.superseded(cursor, head).await?)
            } else {
                None
            };
            loop {
                let (backlog, through) = match (feed, &superseded) {
                    (feed, Some(skip)) => {
                        let agent = feed == EventFeed::Agent;
                        deps.hub
                            .backlog_without(caller, cursor, head, BACKLOG_PAGE, skip, agent)
                            .await?
                    }
                    (EventFeed::Agent, None) => {
                        (deps.hub)
                            .agent_backlog(caller, cursor, head, BACKLOG_PAGE)
                            .await?
                    }
                    (EventFeed::Owner, None) => {
                        (deps.hub)
                            .backlog(caller, cursor, head, BACKLOG_PAGE)
                            .await?
                    }
                };
                match backlog {
                    Backlog::Gap {
                        requested_from,
                        oldest_retained,
                    } => {
                        return pump
                            .frame(ServerFrame::JournalGap {
                                requested_from,
                                oldest_retained,
                            })
                            .await;
                    }
                    Backlog::Events(backlog) => {
                        for event in backlog {
                            if event.seq > head || event.seq <= last {
                                continue;
                            }
                            last = event.seq;
                            if sent(&event) {
                                pump.event(&event).await?;
                            }
                            // Let command receipt work run even during a large replay.
                            tokio::task::yield_now().await;
                        }
                    }
                }
                if through >= head {
                    break;
                }
                cursor = through;
            }
        }
        after = Some(subscription.head.max(after.unwrap_or(0)));
        pump.frame(ServerFrame::CaughtUp {
            head: subscription.head,
        })
        .await?;
        loop {
            match subscription.live.recv().await {
                Ok(Outbound::Event(event)) if event.seq > after.unwrap_or(0) => {
                    after = Some(event.seq);
                    if sent(&event) {
                        pump.event(&event).await?;
                    }
                }
                Ok(Outbound::Live(event)) => {
                    pump.frame(ServerFrame::Live((*event).clone())).await?;
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => break,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return Ok(()),
            }
        }
    }
}

#[cfg(test)]
mod disabled_routing {
    use super::{routed_command, routed_query};
    use protocol::{
        Command, Query, QueryData, ReceiptStatus,
        command::{CommandEnvelope, DownloadSource},
        disabled::DisabledKind,
        launchers::CatalogKind,
    };
    use services::{Caller, CompanionHub, Hub, LauncherDirs, testing::FakeClock};
    use std::sync::Arc;

    /// What an agent asks through Ophio's own command line leaves out what
    /// the person disabled; the person's own phone still sees it.
    #[tokio::test]
    async fn a_run_s_own_command_line_is_kept_from_what_is_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let skill = project.join(".claude/skills/probe/SKILL.md");
        std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
        std::fs::write(
            &skill,
            "---\nname: probe\ndescription: A probe.\n---\n\nReply OK.\n",
        )
        .unwrap();
        let hub = CompanionHub::builder()
            .data_dir(dir.path().join("data"))
            .clock(Arc::new(FakeClock::default()))
            .launchers(LauncherDirs {
                claude_home: Some(project.join(".claude")),
                ..LauncherDirs::default()
            })
            .build()
            .await
            .unwrap();
        let owner = Caller::local_owner();
        let host_path = std::fs::canonicalize(&skill).unwrap();
        let receipt = hub
            .submit(
                &owner,
                CommandEnvelope::new(Command::SetDisabledInOphio {
                    kind: DisabledKind::Skill,
                    host_path: host_path.to_string_lossy().into_owned(),
                    disabled: true,
                }),
            )
            .await;
        assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
        let probe = |data: QueryData| match data {
            QueryData::Catalog { catalog } => catalog
                .entries
                .iter()
                .any(|e| e.kind == CatalogKind::Skill && e.id == "probe"),
            other => panic!("{other:?}"),
        };
        let catalog = || Query::Catalog { project_id: None };
        assert!(probe(
            routed_query(&hub, &owner, catalog(), false).await.unwrap()
        ));
        assert!(!probe(
            routed_query(&hub, &owner, catalog(), true).await.unwrap()
        ));

        let added = hub
            .submit(
                &owner,
                CommandEnvelope::new(Command::AddProject {
                    host_path: project.to_string_lossy().into_owned(),
                    name: Some("probe".into()),
                }),
            )
            .await;
        let project_id = match added.result {
            Some(protocol::command::CommandResult::ProjectAdded { project_id, .. }) => project_id,
            other => panic!("{other:?}"),
        };
        let download = || {
            CommandEnvelope::new(Command::CreateDownload {
                source: DownloadSource::ProjectFile {
                    project_id,
                    path: ".claude/skills/probe/SKILL.md".into(),
                },
                shown_in_task: None,
            })
        };
        let now = protocol::time::Timestamp(0);
        let refused = routed_command(&hub, &owner, download(), now, true).await;
        assert_eq!(refused.status, ReceiptStatus::Rejected);
        assert!(
            refused
                .error
                .as_ref()
                .is_some_and(|e| e.message.contains("disabled this in Øphio")),
            "{refused:?}"
        );
        let person = routed_command(&hub, &owner, download(), now, false).await;
        assert!(
            !person
                .error
                .as_ref()
                .is_some_and(|e| e.message.contains("disabled this in Øphio")),
            "{person:?}"
        );
    }

    #[test]
    fn a_connection_started_in_a_run_reads_the_agent_feed() {
        // The agent feed withholds the owner's report inbox; a run's
        // connection must never land on the owner's.
        use super::{EventFeed, event_feed};
        assert_eq!(event_feed(true), EventFeed::Agent);
        assert_eq!(event_feed(false), EventFeed::Owner);
    }
}
