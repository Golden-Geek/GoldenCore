use super::*;
use golden_engine::application::{AppliedUiTransactionBatch, PendingUiTransactionBatch};

#[derive(Default)]
pub(super) struct PendingWsWork {
    snapshots: PendingWsSnapshots,
    operations: Vec<(WsControlRequest, PendingUiTransactionBatch)>,
}

struct WsControlRequest {
    client_id: u64,
    request_id: String,
    include_self_events: bool,
    format: WsControlFormat,
}

enum WsControlFormat {
    Single(Option<&'static str>),
    Batch(Option<Instant>),
}

pub(super) fn spawn_ws_hub<T: ProjectLifecycle + 'static>(
    context: WsHubContext<T>,
    dispatch_interval: Duration,
    value_flush_interval: Duration,
    workers: &mut ServerWorkers,
) -> std::io::Result<WsHubHandle> {
    let (cmd_tx, cmd_rx) = mpsc::sync_channel::<WsHubCommand>(WS_HUB_COMMAND_CAPACITY);
    let readiness = context.readiness.clone();
    let shutdown = workers.shutdown.clone();
    workers.spawn("golden-ui-hub", move || {
        ws_hub_loop(context, cmd_rx, dispatch_interval, value_flush_interval, shutdown)
    })?;
    Ok(WsHubHandle { cmd_tx, readiness })
}

pub(super) fn ws_hub_loop<T: ProjectLifecycle>(
    context: WsHubContext<T>,
    cmd_rx: Receiver<WsHubCommand>,
    dispatch_interval: Duration,
    value_flush_interval: Duration,
    shutdown: UiServerShutdown,
) {
    let mut clients = HashMap::<u64, WsClientState>::new();
    let mut origins = HashMap::<EngineTime, WsEventOrigin>::new();
    let mut last_value_flush_at = Instant::now();
    let mut pending = PendingWsWork::default();

    while !shutdown.is_requested() {
        match cmd_rx.recv_timeout(dispatch_interval) {
            Ok(WsHubCommand::Shutdown) => break,
            Ok(command) => {
                handle_ws_hub_command(&context, &mut clients, &mut origins, &mut pending, command);
                for _ in 1..WS_HUB_SERVICE_BUDGET {
                    if shutdown.is_requested() {
                        break;
                    }
                    let Ok(next) = cmd_rx.try_recv() else {
                        break;
                    };
                    handle_ws_hub_command(&context, &mut clients, &mut origins, &mut pending, next);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        collect_ws_snapshot_completions(&mut pending.snapshots, &mut clients);
        let mut operations = std::mem::take(&mut pending.operations);
        operations.retain_mut(|(request, operation)| {
            let Some(result) = operation.try_complete_deferred() else {
                return true;
            };
            finish_ws_transactions(&context, &mut clients, &mut origins, request, result);
            false
        });
        let awaiting_origin: Vec<_> = operations
            .iter()
            .filter_map(|(request, _)| (!request.include_self_events).then_some(request.client_id))
            .collect();
        pending.operations = operations;

        let value_flush_due = last_value_flush_at.elapsed() >= value_flush_interval;
        if dispatch_ws_batches(
            &context.read_model,
            &mut clients,
            &mut origins,
            value_flush_due,
            &awaiting_origin,
        ) {
            last_value_flush_at = Instant::now();
        }
    }
    for client in clients.values() {
        client.connection.close();
        let _ = client.outbound.push(WsOutbound::Close);
    }
}

pub(super) fn handle_ws_hub_command<T: ProjectLifecycle>(
    context: &WsHubContext<T>,
    clients: &mut HashMap<u64, WsClientState>,
    origins: &mut HashMap<EngineTime, WsEventOrigin>,
    pending: &mut PendingWsWork,
    command: WsHubCommand,
) {
    match command {
        WsHubCommand::Shutdown => {}
        WsHubCommand::RegisterClient {
            client_id,
            outbound,
            connection,
        } => {
            if clients.len() >= MAX_WS_CLIENTS && !clients.contains_key(&client_id) {
                connection.close();
                eprintln!("[ui-ws] rejected client {client_id}: maximum of {MAX_WS_CLIENTS} clients reached");
                let _ = outbound.push(WsOutbound::Close);
                context.readiness.update(clients);
                return;
            }
            clients.insert(
                client_id,
                WsClientState {
                    outbound,
                    subscriptions: HashMap::new(),
                    connection,
                },
            );
            eprintln!(
                "[ui-ws] client {client_id} registered (connected_clients={})",
                clients.len()
            );

            send_to_client(
                clients,
                client_id,
                WsServerMessage::Hello {
                    protocol_version: UI_PROTOCOL_VERSION.to_string(),
                    client_id,
                    session_id: context.session_id.clone(),
                },
            );
        }
        WsHubCommand::BindClientInstance {
            client_id,
            client_instance_id,
        } => {
            let Some(client) = clients.get_mut(&client_id) else {
                return;
            };
            if client.connection.client_instance_id() == Some(client_instance_id.as_str()) {
                return;
            }
            if client.connection.client_instance_id().is_some() {
                client.connection.close();
                let _ = client.outbound.push(WsOutbound::Close);
                return;
            }
            client.connection = client.connection.with_client_instance_id(&client_instance_id);

            // The live set is capped at MAX_WS_CLIENTS. Derive this rare lookup
            // instead of retaining a second index after slow-client eviction.
            let previous = clients.iter().find_map(|(id, client)| {
                (*id != client_id && client.connection.client_instance_id() == Some(client_instance_id.as_str()))
                    .then_some(*id)
            });
            if let Some(previous) = previous
                && let Some(client) = clients.remove(&previous)
            {
                client.connection.close();
                let _ = client.outbound.push(WsOutbound::Close);
            }
        }
        WsHubCommand::UnregisterClient { client_id } => {
            pending.snapshots.remove_client(client_id);
            let removed = clients.remove(&client_id);
            let subscription_count = removed.as_ref().map_or(0, |client| client.subscriptions.len());
            eprintln!(
                "[ui-ws] client {client_id} unregistered (removed_subscriptions={subscription_count}, connected_clients={})",
                clients.len()
            );
        }
        WsHubCommand::Subscribe {
            client_id,
            subscription_id,
            interest,
            from,
        } => {
            let subscription_limit_reached = clients
                .get(&client_id)
                .is_some_and(|client| !client_accepts_subscription(client, &subscription_id));
            if subscription_limit_reached {
                send_to_client(
                    clients,
                    client_id,
                    WsServerMessage::Error {
                        code: None,
                        message: format!("maximum of {MAX_SUBSCRIPTIONS_PER_CLIENT} subscriptions per client reached"),
                        request_id: None,
                    },
                );
                context.readiness.update(clients);
                return;
            }
            let project_generation = context.read_model.current_project_generation();
            let stale = from.is_some_and(|cursor| cursor.project_generation != project_generation.get());
            if let Some(client) = clients.get_mut(&client_id) {
                let _replaced = client
                    .subscriptions
                    .insert(
                        subscription_id.clone(),
                        WsSubscriptionState {
                            interest,
                            project_generation,
                            cursor: from.map(|cursor| cursor.at),
                            last_runtime_stats: None,
                            pending_value_events: PendingValueEvents::default(),
                            awaiting_resync: stale,
                        },
                    )
                    .is_some();
            }
            if stale {
                send_to_client(
                    clients,
                    client_id,
                    WsServerMessage::ResyncRequired {
                        subscription_id,
                        plane: None,
                        reason: "project_generation_changed".into(),
                    },
                );
            }
        }
        WsHubCommand::Unsubscribe {
            client_id,
            subscription_id,
        } => {
            if let Some(client) = clients.get_mut(&client_id) {
                let _existed = client.subscriptions.remove(&subscription_id).is_some();
            } else {
                eprintln!("[ui-ws] unsubscribe ignored for unknown client {client_id} id='{subscription_id}'");
            }
        }
        WsHubCommand::Snapshot {
            client_id,
            request_id,
            scope,
        } => {
            let capture = context.read_model.capture_snapshot(scope);
            match pending
                .snapshots
                .submit(&context.snapshot_encoding, client_id, request_id.clone(), capture)
            {
                Ok(()) => {}
                Err(error) => send_to_client(
                    clients,
                    client_id,
                    WsServerMessage::Error {
                        code: None,
                        message: error.to_string(),
                        request_id: Some(request_id),
                    },
                ),
            }
        }
        WsHubCommand::Replay {
            client_id,
            request_id,
            scope,
            from,
        } => {
            let replay = context.read_model.replay_from_cursor(from, scope);
            send_to_client(
                clients,
                client_id,
                WsServerMessage::Replay {
                    request_id,
                    project_generation: replay.project_generation,
                    batch: replay.batch,
                },
            );
        }
        WsHubCommand::Intent {
            client_id,
            request_id,
            project_generation,
            intent,
            include_self_events,
        } => {
            let kind = ui_perf_trace_enabled().then(|| ui_intent_kind(&intent));
            apply_ws_transactions(
                context,
                clients,
                origins,
                pending,
                WsControlRequest {
                    client_id,
                    request_id,
                    include_self_events,
                    format: WsControlFormat::Single(kind),
                },
                project_generation,
                vec![*intent],
            );
        }
        WsHubCommand::IntentBatch {
            client_id,
            request_id,
            project_generation,
            intents,
            include_self_events,
        } => {
            apply_ws_transactions(
                context,
                clients,
                origins,
                pending,
                WsControlRequest {
                    client_id,
                    request_id,
                    include_self_events,
                    format: WsControlFormat::Batch(ui_perf_trace_enabled().then(Instant::now)),
                },
                project_generation,
                intents,
            );
        }
    }
    context.readiness.update(clients);
}

fn apply_ws_transactions<T: ProjectLifecycle>(
    context: &WsHubContext<T>,
    clients: &mut HashMap<u64, WsClientState>,
    origins: &mut HashMap<EngineTime, WsEventOrigin>,
    pending: &mut PendingWsWork,
    request: WsControlRequest,
    project_generation: Option<u64>,
    intents: Vec<UiEditIntent>,
) {
    let Some(client) = clients.get(&request.client_id) else {
        return;
    };
    let operation =
        match context
            .runtime
            .submit_ui_client_transaction_batch(intents, &client.connection, project_generation, true)
        {
            Ok(operation) => operation,
            Err(error) => {
                send_application_error(clients, request.client_id, request.request_id, &error);
                return;
            }
        };
    send_to_client(
        clients,
        request.client_id,
        WsServerMessage::Control {
            update: UiControlUpdate::pending(request.request_id.clone(), UiControlPhase::Accepted),
        },
    );
    if operation.is_deferred() {
        pending.operations.push((request, operation));
    } else {
        finish_ws_transactions(context, clients, origins, &request, operation.wait());
    }
}

fn finish_ws_transactions<T: ProjectLifecycle>(
    context: &WsHubContext<T>,
    clients: &mut HashMap<u64, WsClientState>,
    origins: &mut HashMap<EngineTime, WsEventOrigin>,
    request: &WsControlRequest,
    result: Result<AppliedUiTransactionBatch, ApplicationError>,
) {
    let batch = match result {
        Ok(batch) => batch,
        Err(error) => {
            send_application_error(clients, request.client_id, request.request_id.clone(), &error);
            return;
        }
    };
    save_preferences_after_change(
        &context.runtime,
        context.preferences.as_ref(),
        batch.preferences_changed,
    );
    let mut event_count = 0;
    let kind = match request.format {
        WsControlFormat::Single(kind) => kind,
        WsControlFormat::Batch(Some(_)) => Some("batch"),
        WsControlFormat::Batch(None) => None,
    };
    let mut acks = Vec::with_capacity(batch.transactions.len());
    for result in batch.transactions {
        for event in result.events.events.iter() {
            origins.insert(
                event.time,
                WsEventOrigin {
                    project_generation: result.project_generation,
                    client_id: request.client_id,
                    include_self_events: request.include_self_events,
                },
            );
        }
        event_count += result.events.events.len();
        if let Some(kind) = kind {
            log_ui_intent_timing("ui-ws", &ui_intent_timing_from_application(kind, &result));
        }
        acks.push(result.acknowledgement);
    }
    if let WsControlFormat::Batch(Some(started)) = request.format {
        let total_ms = started.elapsed().as_millis();
        if acks.len() > 1 || total_ms >= 5 {
            eprintln!(
                "[ui-ws] intent_batch count={} events={event_count} total_ms={total_ms}",
                acks.len()
            );
        }
    }
    let phase = if acks.iter().all(|ack| ack.success) {
        UiControlPhase::Applied
    } else {
        UiControlPhase::Rejected
    };
    let acknowledgement = match request.format {
        WsControlFormat::Single(_) => Some(acks.pop().expect("single intent acknowledgement")),
        WsControlFormat::Batch(_) => None,
    };
    send_to_client(
        clients,
        request.client_id,
        WsServerMessage::Control {
            update: UiControlUpdate {
                request_id: request.request_id.clone(),
                phase,
                acknowledgement,
                acknowledgements: acks,
            },
        },
    );
}
