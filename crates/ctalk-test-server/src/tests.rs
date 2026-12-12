use super::*;
mod burst;

#[tokio::test]
async fn live_notices_follow_commit_and_do_not_repeat() {
    use ctalk_client::NoticeKind;
    use ctalk_protocol::{CommandBody, MentionView};

    let (server, api) = fixture(settings()).await;
    let alice = manager(api.clone());
    let bob = manager(api);
    let mut alice_notices = alice.subscribe_notices();
    let mut bob_notices = bob.subscribe_notices();
    for (client, login) in [(&alice, "alice"), (&bob, "bob")] {
        client
            .sign_in(login.into(), "ctalk-test".into())
            .await
            .unwrap();
        expect_phase(&mut client.subscribe(), Phase::Ready).await;
    }
    assert!(bob_notices.try_recv().is_err()); // Initial snapshots are silent.
    let room = synthetic_id(10);
    let mut target = None;
    for (sender, receiver, kind) in [
        (&alice, &bob, NoticeKind::Message),
        (&bob, &alice, NoticeKind::Reply),
        (&alice, &bob, NoticeKind::Mention),
    ] {
        let id = Uuid::new_v4();
        let pending = sender
            .command(
                Some(room),
                CommandBody::MessageCreate {
                    message_id: id,
                    text: "@테스트 새 메시지".into(),
                    reply_to_message_id: target,
                    mentions: if kind == NoticeKind::Mention {
                        vec![MentionView {
                            user_id: user(receiver),
                            start: 0,
                            end: 4,
                        }]
                    } else {
                        vec![]
                    },
                    attachment_ids: vec![],
                },
            )
            .await
            .unwrap();
        let notices = if kind == NoticeKind::Reply {
            &mut alice_notices
        } else {
            &mut bob_notices
        };
        let notice = timeout(Duration::from_secs(5), notices.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (notice.room_id, notice.message_id, notice.kind),
            (room, Some(id), kind)
        );
        assert!(receiver.accepts_notice(&notice));
        assert!(!sender.accepts_notice(&notice));
        assert!(receiver.message(room, id).await.unwrap().is_some());
        let event = server.state.fixture.data.lock().unwrap().rooms[0]
            .events
            .last()
            .unwrap()
            .clone();
        assert_eq!(event.command_id, Some(pending.command.command_id));
        server
            .state
            .fixture
            .push
            .send(fixture_sync::Live::Event(event))
            .unwrap();
        assert!(timeout(Duration::from_millis(150), notices.recv())
            .await
            .is_err());
        target = Some(id);
    }
    alice.logout().await.unwrap();
    bob.logout().await.unwrap();
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn tracked_poll_vote_recovers_a_rejected_receipt_after_lost_ack() {
    use ctalk_protocol::{Command, CommandBody, Outcome, PollOptionView};

    let (server, api) = fixture(settings()).await;
    let alice = manager(api);
    alice
        .sign_in("alice".into(), "ctalk-test".into())
        .await
        .unwrap();
    expect_phase(&mut alice.subscribe(), Phase::Ready).await;
    let room = synthetic_id(10);
    let poll = Uuid::new_v4();
    alice
        .command(
            Some(room),
            CommandBody::PollCreate {
                message_id: poll,
                title: "Tracked vote".into(),
                options: vec![
                    PollOptionView {
                        option_id: Uuid::new_v4(),
                        label: "A".into(),
                    },
                    PollOptionView {
                        option_id: Uuid::new_v4(),
                        label: "B".into(),
                    },
                ],
            },
        )
        .await
        .unwrap();
    wait_message(&alice, room, poll, |message| message.poll.is_some()).await;

    let vote = Command {
        command_id: Uuid::new_v4(),
        room_id: Some(room),
        body: CommandBody::PollVote {
            message_id: poll,
            option_id: Some(Uuid::new_v4()),
        },
    };
    server
        .state
        .fixture
        .drop_next_ack
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let receipt = alice
        .tracked_command(vote.clone(), false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(receipt.outcome, Outcome::Rejected);
    assert_eq!(receipt.command_id, vote.command_id);
    let pending = alice
        .pending(room)
        .await
        .unwrap()
        .into_iter()
        .find(|entry| entry.command.command_id == vote.command_id)
        .unwrap();
    assert_eq!(pending.delivery, ctalk_client::Delivery::Failed);
    let retried = alice.tracked_command(vote, true).await.unwrap().unwrap();
    assert_eq!(
        (retried.command_id, retried.outcome),
        (receipt.command_id, receipt.outcome)
    );
    assert!(alice
        .message(room, poll)
        .await
        .unwrap()
        .unwrap()
        .poll
        .unwrap()
        .votes
        .is_empty());
    alice.logout().await.unwrap();
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn applies_messaging_commands_and_recovers_a_lost_ack_without_replay() {
    use ctalk_protocol::{CommandBody as C, MentionView, Outcome, PollOptionView, RoomKind, Seq};
    let (server, api) = fixture(settings()).await;
    let alice = manager(api.clone());
    let bob = manager(api);
    alice
        .sign_in("alice".into(), "ctalk-test".into())
        .await
        .unwrap();
    bob.sign_in("bob".into(), "ctalk-test".into())
        .await
        .unwrap();
    expect_phase(&mut alice.subscribe(), Phase::Ready).await;
    expect_phase(&mut bob.subscribe(), Phase::Ready).await;
    let room = synthetic_id(10);
    let alice_id = user(&alice);
    let bob_id = user(&bob);
    let message = Uuid::new_v4();
    let pending = alice
        .command(
            Some(room),
            C::MessageCreate {
                message_id: message,
                text: "한글 #CtAlk_05(메시지)%".into(),
                reply_to_message_id: None,
                mentions: vec![],
                attachment_ids: vec![],
            },
        )
        .await
        .unwrap();
    assert_eq!(pending.delivery, ctalk_client::Delivery::Pending);
    let original = wait_message(&bob, room, message, |_| true).await;
    assert_eq!(original.sender_id, alice_id);
    assert_eq!(original.message_seq, Seq(4));
    let repeat = server
        .state
        .fixture
        .command(alice_id, pending.command.clone());
    assert_eq!(repeat.outcome, Outcome::Committed);
    assert_eq!(repeat.message_seq, Some(Seq(4)));
    assert_eq!(
        server.state.fixture.data.lock().unwrap().rooms[0]
            .events
            .len(),
        4
    );

    let hits = bob
        .search(room, "#ctalk_05(메시지)%".into(), None)
        .await
        .unwrap();
    assert_eq!(
        hits.hits
            .iter()
            .map(|hit| hit.message_id)
            .collect::<Vec<_>>(),
        [message]
    );
    let context = bob.context(room, message).await.unwrap();
    assert_eq!(context.anchor_message_id, message);
    assert_eq!(context.page.messages.len(), 4);
    let history = bob.load_history(room, Seq(4)).await.unwrap();
    assert_eq!(history.messages.len(), 3);
    assert_eq!(
        bob.load_newer(room, Seq(3)).await.unwrap().messages[0].message_id,
        message
    );

    let reply = Uuid::new_v4();
    bob.command(
        Some(room),
        C::MessageCreate {
            message_id: reply,
            text: "@앨리스 답장".into(),
            reply_to_message_id: Some(message),
            mentions: vec![MentionView {
                user_id: alice_id,
                start: 0,
                end: 4,
            }],
            attachment_ids: vec![],
        },
    )
    .await
    .unwrap();
    let reply = wait_message(&alice, room, reply, |_| true).await;
    assert_eq!(reply.reply_to_message_id, Some(message));
    assert_eq!(reply.mentions[0].user_id, alice_id);

    let forbidden = bob
        .command(
            Some(room),
            C::MessageDelete {
                message_id: message,
            },
        )
        .await
        .unwrap();
    eventually(|| async {
        bob.pending(room).await.unwrap().iter().any(|row| {
            row.command.command_id == forbidden.command.command_id
                && row.delivery == ctalk_client::Delivery::Failed
        })
    })
    .await;
    bob.command(
        Some(room),
        C::ReactionSet {
            message_id: message,
            reaction_id: "thumbs_up".into(),
            active: true,
        },
    )
    .await
    .unwrap();
    wait_message(&alice, room, message, |message| {
        message
            .reactions
            .iter()
            .any(|entry| entry.user_ids.contains(&bob_id))
    })
    .await;
    bob.command(
        Some(room),
        C::ReactionSet {
            message_id: message,
            reaction_id: "thumbs_up".into(),
            active: false,
        },
    )
    .await
    .unwrap();
    wait_message(&alice, room, message, |message| {
        message.reactions.is_empty()
    })
    .await;

    let poll = Uuid::new_v4();
    let option = Uuid::new_v4();
    alice
        .command(
            Some(room),
            C::PollCreate {
                message_id: poll,
                title: "점심".into(),
                options: vec![
                    PollOptionView {
                        option_id: option,
                        label: "A".into(),
                    },
                    PollOptionView {
                        option_id: Uuid::new_v4(),
                        label: "B".into(),
                    },
                ],
            },
        )
        .await
        .unwrap();
    wait_message(&bob, room, poll, |message| message.poll.is_some()).await;
    bob.command(
        Some(room),
        C::PollVote {
            message_id: poll,
            option_id: Some(option),
        },
    )
    .await
    .unwrap();
    wait_message(&alice, room, poll, |message| {
        message
            .poll
            .as_ref()
            .is_some_and(|entry| entry.votes.len() == 1)
    })
    .await;
    alice
        .command(Some(room), C::PollClose { message_id: poll })
        .await
        .unwrap();
    wait_message(&bob, room, poll, |message| {
        message
            .poll
            .as_ref()
            .is_some_and(|entry| entry.closed_event_seq.is_some())
    })
    .await;

    server
        .state
        .fixture
        .drop_next_ack
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let read = bob
        .command(
            Some(room),
            C::ReadAdvance {
                last_read_message_seq: Seq(6),
            },
        )
        .await
        .unwrap();
    eventually(|| async {
        bob.snapshot().rooms.is_some_and(|rooms| {
            rooms.rooms.iter().any(|entry| {
                entry.room_id == room
                    && entry.read_state.last_read_message_seq == Seq(6)
                    && entry.unread_count == 0
            })
        }) && !bob
            .pending(room)
            .await
            .unwrap()
            .iter()
            .any(|entry| entry.command.command_id == read.command.command_id)
    })
    .await;
    assert!(server
        .state
        .fixture
        .data
        .lock()
        .unwrap()
        .receipts
        .contains_key(&(bob_id, read.command.command_id)));

    alice
        .command(
            Some(room),
            C::MessageEdit {
                message_id: message,
                text: "수정됨".into(),
                mentions: vec![],
            },
        )
        .await
        .unwrap();
    wait_message(&bob, room, message, |message| {
        message.text.as_deref() == Some("수정됨")
    })
    .await;
    alice
        .command(
            Some(room),
            C::MessageDelete {
                message_id: message,
            },
        )
        .await
        .unwrap();
    wait_message(&bob, room, message, |message| {
        matches!(message.kind, ctalk_protocol::MessageKind::Deleted)
    })
    .await;

    alice
        .command(
            None,
            C::RoomCreate {
                kind: RoomKind::Direct,
                name: None,
                member_ids: vec![bob_id],
            },
        )
        .await
        .unwrap();
    alice
        .command(
            None,
            C::RoomCreate {
                kind: RoomKind::Group,
                name: Some("새 프로젝트".into()),
                member_ids: vec![bob_id, synthetic_id(3)],
            },
        )
        .await
        .unwrap();
    eventually(|| async {
        bob.snapshot().rooms.is_some_and(|rooms| {
            rooms.rooms.iter().any(|room| room.kind == RoomKind::Direct)
                && rooms.rooms.iter().any(|room| room.name == "새 프로젝트")
        })
    })
    .await;
    alice.logout().await.unwrap();
    bob.logout().await.unwrap();
    server.shutdown().await.unwrap();
}

async fn wait_message(
    manager: &SessionManager,
    room: Uuid,
    id: Uuid,
    accept: impl Fn(&ctalk_protocol::MessageView) -> bool,
) -> ctalk_protocol::MessageView {
    timeout(Duration::from_secs(6), async {
        loop {
            if let Ok(Some(message)) = manager.message(room, id).await {
                if accept(&message) {
                    return message;
                }
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("message projection did not arrive")
}

async fn eventually<F: std::future::Future<Output = bool>>(mut check: impl FnMut() -> F) {
    timeout(Duration::from_secs(8), async {
        while !check().await {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("expected session state did not arrive");
}

#[tokio::test]
async fn recovers_socket_gaps_duplicates_and_expired_cursor_from_the_shared_contract() {
    use ctalk_protocol::Seq;

    let (server, api) = fixture(settings()).await;
    let manager = manager(api);
    manager
        .sign_in("alice".into(), "ctalk-test".into())
        .await
        .unwrap();
    let mut view = manager.subscribe();
    expect_phase(&mut view, Phase::Ready).await;
    let room_id = synthetic_id(10);
    assert_eq!(
        manager.cached_messages(room_id, None).await.unwrap().len(),
        3
    );
    let event = {
        let mut catalog = server.state.fixture.data.lock().unwrap();
        let room = &mut catalog.rooms[0];
        room.append("REST로 복구".into());
        room.append("실시간과 중복".into())
    };
    server
        .state
        .fixture
        .push
        .send(crate::fixture_sync::Live::Event(event.clone()))
        .unwrap();
    server
        .state
        .fixture
        .push
        .send(crate::fixture_sync::Live::Event(event))
        .unwrap();
    timeout(
        Duration::from_secs(5),
        view.wait_for(|view| {
            view.rooms.as_ref().is_some_and(|rooms| {
                rooms.rooms.iter().any(|room| {
                    room.room_id == room_id && room.head_event_seq == ctalk_protocol::Seq(5)
                })
            })
        }),
    )
    .await
    .unwrap()
    .unwrap();
    let rows = manager.cached_messages(room_id, None).await.unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[3].text.as_deref(), Some("REST로 복구"));
    assert_eq!(rows[4].text.as_deref(), Some("실시간과 중복"));

    let latest = {
        let mut catalog = server.state.fixture.data.lock().unwrap();
        let room = &mut catalog.rooms[0];
        for n in 6..106 {
            room.append(format!("증분 {n}"));
        }
        // Leave more than one response page unseen by the live receiver.
        room.append("증분 106".into())
    };
    server
        .state
        .fixture
        .push
        .send(crate::fixture_sync::Live::Event(latest))
        .unwrap();
    timeout(
        Duration::from_secs(5),
        view.wait_for(|view| {
            view.rooms.as_ref().is_some_and(|rooms| {
                rooms.rooms.iter().any(|room| {
                    room.room_id == room_id && room.head_event_seq == ctalk_protocol::Seq(106)
                })
            })
        }),
    )
    .await
    .unwrap()
    .unwrap();
    let mut stored = manager
        .cached_messages(room_id, Some(ctalk_protocol::Seq(7)))
        .await
        .unwrap();
    stored.extend(manager.cached_messages(room_id, None).await.unwrap());
    assert_eq!(
        stored
            .into_iter()
            .map(|item| item.message_seq.0)
            .collect::<Vec<_>>(),
        (1..=106).collect::<Vec<_>>()
    );

    {
        let mut catalog = server.state.fixture.data.lock().unwrap();
        let room = &mut catalog.rooms[0];
        for n in 107..=125 {
            room.append(format!("복구 {n}"));
        }
        room.retained_from = ctalk_protocol::Seq(110);
    }
    let records = server.state.records.lock().unwrap();
    let first = records
        .values()
        .find(|s| s.user.user_id == synthetic_id(1))
        .unwrap();
    first
        .connection
        .as_ref()
        .unwrap()
        .stop
        .send_replace(Some(Shutdown::Interrupt));
    drop(records);
    timeout(
        Duration::from_secs(5),
        view.wait_for(|view| {
            view.phase == Phase::Ready
                && view.rooms.as_ref().is_some_and(|rooms| {
                    rooms.rooms.iter().any(|room| {
                        room.room_id == room_id && room.head_event_seq == ctalk_protocol::Seq(125)
                    })
                })
        }),
    )
    .await
    .unwrap()
    .unwrap();
    let messages = manager.cached_messages(room_id, None).await.unwrap();
    assert_eq!(messages.len(), 50);
    assert_eq!(
        messages.first().unwrap().message_seq,
        ctalk_protocol::Seq(76)
    );
    assert!(manager
        .cached_messages(room_id, Some(Seq(76)))
        .await
        .unwrap()
        .is_empty());
    assert!(manager.has_older_messages(room_id, Seq(76)).await.unwrap());
    let previous = {
        let mut catalog = server.state.fixture.data.lock().unwrap();
        catalog.rooms[0].messages.drain(..75).collect::<Vec<_>>()
    };
    assert!(!manager.has_older_messages(room_id, Seq(76)).await.unwrap());
    server.state.fixture.data.lock().unwrap().rooms[0]
        .messages
        .splice(0..0, previous);
    assert!(!manager.has_older_messages(room_id, Seq(1)).await.unwrap());
    assert!(matches!(
        manager.has_older_messages(Uuid::new_v4(), Seq(76)).await,
        Err(ClientError::Remote(ErrorCode::RoomNotFound))
    ));
    assert_eq!(
        manager.cached_messages(room_id, None).await.unwrap().len(),
        50
    );
    let page = manager
        .load_history(room_id, ctalk_protocol::Seq(76))
        .await
        .unwrap();
    assert_eq!(page.as_of_event_seq, ctalk_protocol::Seq(125));
    assert_eq!(
        page.messages.last().unwrap().message_seq,
        ctalk_protocol::Seq(75)
    );
    assert_eq!(
        manager.cached_messages(room_id, None).await.unwrap().len(),
        100
    );
    manager.logout().await.unwrap();
    manager
        .sign_in("alice".into(), "ctalk-test".into())
        .await
        .unwrap();
    expect_phase(&mut view, Phase::Ready).await;
    assert_eq!(
        manager.cached_messages(room_id, None).await.unwrap().len(),
        100
    );
    manager.logout().await.unwrap();
    server.shutdown().await.unwrap();
}
use ctalk_client::{
    ClientError, LoginFailure, LoginStage, Phase, Policy, ServerApiClient, SessionManager,
};
use futures_util::StreamExt;
use tokio::{sync::watch::Receiver, time::sleep};
use tokio_tungstenite::{
    connect_async_tls_with_config,
    tungstenite::{client::IntoClientRequest, Message as WireMessage},
    Connector,
};

struct LocalManager {
    manager: SessionManager,
    _directory: tempfile::TempDir,
}

impl std::ops::Deref for LocalManager {
    type Target = SessionManager;
    fn deref(&self) -> &Self::Target {
        &self.manager
    }
}

fn manager(api: ServerApiClient) -> LocalManager {
    let directory = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(
        api,
        Uuid::new_v4(),
        policy(),
        directory.path().to_path_buf(),
    );
    LocalManager {
        manager,
        _directory: directory,
    }
}

fn policy() -> Policy {
    Policy {
        connect_timeout: Duration::from_secs(2),
        heartbeat_timeout: Duration::from_secs(1),
        backoff_min: Duration::from_millis(200),
        backoff_max: Duration::from_millis(400),
    }
}

fn settings() -> Settings {
    Settings {
        ping_interval: Duration::from_millis(50),
        pong_timeout: Duration::from_millis(300),
        ..Settings::default()
    }
}

async fn fixture(settings: Settings) -> (TestServer, ServerApiClient) {
    let server = TestServer::start(([127, 0, 0, 1], 0).into(), settings)
        .await
        .unwrap();
    let api = ServerApiClient::new(&server.url(), Some(server.certificate().as_bytes())).unwrap();
    (server, api)
}

async fn expect_phase(
    updates: &mut Receiver<ctalk_client::Snapshot>,
    phase: Phase,
) -> ctalk_client::Snapshot {
    tokio::time::timeout(
        Duration::from_secs(5),
        updates.wait_for(|view| view.phase == phase),
    )
    .await
    .unwrap_or_else(|_| panic!("did not reach {phase:?}"))
    .unwrap()
    .clone()
}

fn user(manager: &SessionManager) -> Uuid {
    manager.snapshot().user.unwrap().user_id
}

fn generation(server: &TestServer, user_id: Uuid) -> Option<(Uuid, Uuid)> {
    server
        .state
        .records
        .lock()
        .unwrap()
        .values()
        .find(|s| s.user.user_id == user_id && s.validate().is_ok())
        .and_then(|s| s.connection.as_ref().map(|socket| (s.id, socket.id)))
}

#[tokio::test]
async fn reconnects_after_transport_loss_without_a_ui_or_a_new_session() {
    let (server, api) = fixture(settings()).await;
    let manager = manager(api);
    let mut view = manager.subscribe();
    manager
        .sign_in("alice".into(), "ctalk-test".into())
        .await
        .unwrap();
    let ready = expect_phase(&mut view, Phase::Ready).await;
    assert_eq!(ready.rooms.unwrap().rooms.len(), 2);
    let first = generation(&server, user(&manager)).unwrap();
    // Longer than the server's Pong deadline and several Ping cycles.
    sleep(Duration::from_millis(460)).await;
    assert_eq!(generation(&server, user(&manager)), Some(first));

    drop(view);
    {
        let records = server.state.records.lock().unwrap();
        let session = records.values().find(|s| s.id == first.0).unwrap();
        session
            .connection
            .as_ref()
            .unwrap()
            .stop
            .send_replace(Some(Shutdown::Interrupt));
    }
    let mut view = manager.subscribe();
    expect_phase(&mut view, Phase::Reconnecting).await;
    drop(view);
    let second = timeout(Duration::from_secs(4), async {
        loop {
            if let Some(next) = generation(&server, user(&manager)).filter(|next| *next != first) {
                break next;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(second.0, first.0);
    assert_ne!(second.1, first.1);
    expect_phase(&mut manager.subscribe(), Phase::Ready).await;
    let user_id = user(&manager);
    manager.logout().await.unwrap();
    assert_eq!(manager.snapshot().phase, Phase::SignedOut);
    assert!(generation(&server, user_id).is_none());
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn handles_bad_credentials_duplicate_rejection_and_remote_revocation() {
    for duplicate_login in [DuplicateLogin::Reject, DuplicateLogin::Replace] {
        let (server, api) = fixture(Settings {
            duplicate_login,
            ..settings()
        })
        .await;
        let first = manager(api.clone());
        let second = manager(api);
        assert!(matches!(
            first.sign_in("alice".into(), "incorrect".into()).await,
            Err(ClientError::Remote(ErrorCode::AuthFailed))
        ));
        first
            .sign_in("alice".into(), "ctalk-test".into())
            .await
            .unwrap();
        expect_phase(&mut first.subscribe(), Phase::Ready).await;
        let old = generation(&server, user(&first)).unwrap();
        let result = second.sign_in("alice".into(), "ctalk-test".into()).await;
        match duplicate_login {
            DuplicateLogin::Reject => {
                assert!(matches!(
                    result,
                    Err(ClientError::Remote(ErrorCode::SessionActive))
                ));
                assert_eq!(generation(&server, user(&first)), Some(old));
                first.logout().await.unwrap();
            }
            DuplicateLogin::Replace => {
                result.unwrap();
                expect_phase(&mut second.subscribe(), Phase::Ready).await;
                let ended = expect_phase(&mut first.subscribe(), Phase::Ended).await;
                assert_eq!(ended.reason, Some(ErrorCode::SessionRevoked));
                assert!(ended.user.is_none());
                assert_ne!(generation(&server, user(&second)).unwrap().0, old.0);
                second.logout().await.unwrap();
            }
        }
        server.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn releases_session_when_initial_cache_write_fails() {
    let (server, api) = fixture(Settings {
        duplicate_login: DuplicateLogin::Reject,
        ..settings()
    })
    .await;
    let client = manager(api);
    client
        .sign_in("alice".into(), "ctalk-test".into())
        .await
        .unwrap();
    expect_phase(&mut client.subscribe(), Phase::Ready).await;
    client.logout().await.unwrap();

    let path = client
        ._directory
        .path()
        .read_dir()
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "sqlite3"))
        .unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    // Leave the cache able to open, but make the startup update fail.
    db.execute_batch("ALTER TABLE pending_messages RENAME TO saved_pending_messages;")
        .unwrap();
    assert!(matches!(
        client.sign_in("alice".into(), "ctalk-test".into()).await,
        Err(ClientError::Storage)
    ));
    assert_eq!(client.snapshot().phase, Phase::SignedOut);

    db.execute_batch("ALTER TABLE saved_pending_messages RENAME TO pending_messages;")
        .unwrap();
    drop(db);
    client
        .sign_in("alice".into(), "ctalk-test".into())
        .await
        .unwrap();
    expect_phase(&mut client.subscribe(), Phase::Ready).await;
    client.logout().await.unwrap();
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn renews_the_idle_lease_and_expires_at_the_absolute_limit() {
    let (server, api) = fixture(Settings {
        idle_lease: time::Duration::milliseconds(700),
        absolute_lease: time::Duration::milliseconds(2000),
        ..settings()
    })
    .await;
    let manager = manager(api);
    manager
        .sign_in("alice".into(), "ctalk-test".into())
        .await
        .unwrap();
    expect_phase(&mut manager.subscribe(), Phase::Ready).await;
    let generation_before = generation(&server, user(&manager)).unwrap();
    sleep(Duration::from_millis(950)).await;
    assert_eq!(manager.snapshot().phase, Phase::Ready);
    assert_eq!(generation(&server, user(&manager)), Some(generation_before));
    let end = expect_phase(&mut manager.subscribe(), Phase::Ended).await;
    assert_eq!(end.reason, Some(ErrorCode::SessionExpired));
    assert!(end.rooms.is_none());
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn recovers_a_committed_renewal_when_its_response_is_unavailable() {
    let (server, api) = fixture(Settings {
        idle_lease: time::Duration::milliseconds(1600),
        absolute_lease: time::Duration::seconds(20),
        ..settings()
    })
    .await;
    let manager = manager(api);
    manager
        .sign_in("alice".into(), "ctalk-test".into())
        .await
        .unwrap();
    expect_phase(&mut manager.subscribe(), Phase::Ready).await;
    let user_id = user(&manager);
    let initial = generation(&server, user_id).unwrap();
    let expires = || {
        server
            .state
            .records
            .lock()
            .unwrap()
            .values()
            .find(|session| session.id == initial.0)
            .unwrap()
            .expires
    };
    let original = expires();
    server
        .state
        .lose_renewal_response
        .store(true, std::sync::atomic::Ordering::Release);
    eventually(|| async { expires() > original }).await;
    let committed = expires();
    eventually(|| async { expires() > committed }).await;
    assert!(OffsetDateTime::now_utc() >= original);
    assert_eq!(generation(&server, user_id), Some(initial));
    assert_eq!(manager.snapshot().phase, Phase::Ready);
    manager.logout().await.unwrap();
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn revalidates_lease_and_socket_on_resume_without_another_login() {
    let (server, api) = fixture(settings()).await;
    let manager = manager(api.clone());
    manager
        .sign_in("alice".into(), "ctalk-test".into())
        .await
        .unwrap();
    expect_phase(&mut manager.subscribe(), Phase::Ready).await;
    let user_id = user(&manager);
    let first = generation(&server, user_id).unwrap();
    let expires = || {
        server
            .state
            .records
            .lock()
            .unwrap()
            .values()
            .find(|session| session.id == first.0)
            .unwrap()
            .expires
    };
    let previous = expires();
    manager.revalidate_after_resume();
    eventually(|| async {
        expires() > previous
            && generation(&server, user_id)
                .is_some_and(|(session, connection)| session == first.0 && connection != first.1)
    })
    .await;
    expect_phase(&mut manager.subscribe(), Phase::Ready).await;
    assert!(matches!(
        api.login(&LoginRequest {
            login: "alice".into(),
            password: "ctalk-test".into(),
            client_instance_id: Uuid::new_v4(),
        })
        .await,
        Err(ClientError::Remote(ErrorCode::SessionActive))
    ));
    manager.logout().await.unwrap();
    assert!(generation(&server, user_id).is_none());
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn tofu_pin_allows_private_certificates_and_blocks_replacements_before_login() {
    let (server, _) = fixture(settings()).await;
    let (replacement, _) = fixture(settings()).await;
    let url = server.url();
    let der = ctalk_client::inspect_certificate(&url).await.unwrap();
    assert_eq!(ctalk_client::certificate_fingerprint(&der).len(), 95);
    assert!(server.state.records.lock().unwrap().is_empty());

    let other = ctalk_client::inspect_certificate(&replacement.url())
        .await
        .unwrap();
    let wrong_pin = ServerApiClient::new_pinned(&url, &other).unwrap();
    let input = LoginRequest {
        login: "alice".into(),
        password: "ctalk-test".into(),
        client_instance_id: Uuid::new_v4(),
    };
    assert!(matches!(
        wrong_pin.login(&input).await,
        Err(ClientError::Login {
            stage: LoginStage::Discovery,
            failure: LoginFailure::TlsChanged,
        })
    ));
    assert!(server.state.records.lock().unwrap().is_empty());
    assert!(matches!(
        ctalk_client::inspect_certificate(&url.replace("127.0.0.1", "localhost")).await,
        Err(ClientError::Login {
            failure: LoginFailure::TlsName,
            ..
        })
    ));

    let pinned = ServerApiClient::new_pinned(&url, &der).unwrap();
    let manager = manager(pinned);
    manager.sign_in(input.login, input.password).await.unwrap();
    expect_phase(&mut manager.subscribe(), Phase::Ready).await;
    let address = server.addr;
    server.shutdown().await.unwrap();
    let rotated = TestServer::start(address, settings()).await.unwrap();
    manager.revalidate_after_resume();
    let blocked = expect_phase(&mut manager.subscribe(), Phase::Blocked).await;
    assert!(blocked.certificate_changed);
    assert!(rotated.state.records.lock().unwrap().is_empty());
    manager.logout().await.unwrap();
    replacement.shutdown().await.unwrap();
    rotated.shutdown().await.unwrap();
}

#[tokio::test]
async fn server_check_distinguishes_timeout_and_tcp_refusal() {
    let stalled = TcpListener::bind("127.0.0.1:0").unwrap();
    let api =
        ServerApiClient::new(&format!("https://{}", stalled.local_addr().unwrap()), None).unwrap();
    assert!(matches!(
        api.check_server().await,
        Err(ClientError::Login {
            stage: LoginStage::Discovery,
            failure: LoginFailure::Timeout,
        })
    ));
    drop(stalled);
    assert!(matches!(
        api.check_server().await,
        Err(ClientError::Login {
            stage: LoginStage::Discovery,
            failure: LoginFailure::Connection,
        })
    ));
}

#[tokio::test]
async fn network_probe_distinguishes_tcp_tls_and_http_phases() {
    use ctalk_client::diagnostics::{Cause, Failure, ProbePhase};
    let stalled = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("https://{}", stalled.local_addr().unwrap());
    let api = ServerApiClient::new(&origin, None).unwrap();
    let report = api.probe_network().await;
    assert_eq!(report.steps.len(), 3);
    assert_eq!(report.steps[2].phase, ProbePhase::Tls);
    assert_eq!(report.steps[2].fields.failure, Some(Failure::Timeout));
    assert_eq!(report.steps[2].fields.timeout_ms, Some(30_000));
    assert!(report.steps[2].duration_ms >= 30_000);
    assert!(report.steps[2].fields.request_id.is_none());
    drop(stalled);
    let report = api.probe_network().await;
    assert_eq!(report.steps[1].phase, ProbePhase::Tcp);
    assert_eq!(report.steps[1].fields.failure, Some(Failure::Connect));
    assert!(matches!(
        report.steps[1].fields.cause,
        Some(Cause::ConnectionRefused)
    ));
    assert!(report.steps[1].fields.socket_error.is_some());
    assert!(matches!(
        ServerApiClient::new(&origin, Some(b"invalid pem")),
        Err(ClientError::InvalidCertificate)
    ));

    let (server, api) = fixture(settings()).await;
    let report = api.probe_network().await;
    assert_eq!(report.steps.last().unwrap().phase, ProbePhase::Version);
    assert!(report
        .steps
        .iter()
        .all(|step| step.fields.failure.is_none()));
    assert_eq!(report.steps[3].phase, ProbePhase::Http);
    assert_eq!(
        report.steps[3].fields.request_id,
        report.steps[4].fields.request_id
    );
    assert!(report.steps[3].fields.request_id.is_some());
    let untrusted = ServerApiClient::new(&server.url(), None)
        .unwrap()
        .probe_network()
        .await;
    assert_eq!(
        untrusted.steps.last().unwrap().fields.failure,
        Some(Failure::CaUntrusted)
    );
    let wrong_name = ServerApiClient::new(
        &server.url().replace("127.0.0.1", "localhost"),
        Some(server.certificate().as_bytes()),
    )
    .unwrap()
    .probe_network()
    .await;
    assert_eq!(
        wrong_name.steps.last().unwrap().fields.failure,
        Some(Failure::TlsName)
    );
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn network_probe_distinguishes_response_timeout_body_and_version() {
    use ctalk_client::diagnostics::{Failure, ProbePhase};
    let _ = rustls::crypto::ring::default_provider().install_default();
    let identity = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let pem = identity.cert.pem();
    for (body, delay, phase, failure) in [
        (
            "not json",
            0,
            ProbePhase::Parse,
            Some(Failure::InvalidResponse),
        ),
        (
            r#"{"versions":[]}"#,
            0,
            ProbePhase::Version,
            Some(Failure::UnsupportedVersion),
        ),
        (r#"{"versions":[1]}"#, 6000, ProbePhase::Version, None),
        ("", 31_000, ProbePhase::Http, Some(Failure::Timeout)),
    ] {
        let tls = RustlsConfig::from_pem(
            pem.as_bytes().to_vec(),
            identity.signing_key.serialize_pem().into_bytes(),
        )
        .await
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("https://{}", listener.local_addr().unwrap());
        let api = ServerApiClient::new(&origin, Some(pem.as_bytes())).unwrap();
        let handle = Handle::new();
        let routes = Router::new().route(
            DISCOVERY_PATH,
            get(move || async move {
                sleep(Duration::from_millis(delay)).await;
                body
            }),
        );
        let server = axum_server::from_tcp_rustls(listener, tls)
            .unwrap()
            .handle(handle.clone());
        let task = tokio::spawn(server.serve(routes.into_make_service()));
        let report = api.probe_network().await;
        handle.shutdown();
        task.await.unwrap().unwrap();
        let step = report.steps.last().unwrap();
        assert_eq!(step.phase, phase);
        assert_eq!(step.fields.failure, failure);
        assert_eq!(step.fields.timeout_ms, Some(30_000));
    }
}

#[tokio::test]
async fn login_reaches_slow_discovery_and_authentication_responses() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let identity = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let pem = identity.cert.pem();
    let tls = RustlsConfig::from_pem(
        pem.as_bytes().to_vec(),
        identity.signing_key.serialize_pem().into_bytes(),
    )
    .await
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let api = ServerApiClient::new(
        &format!("https://{}", listener.local_addr().unwrap()),
        Some(pem.as_bytes()),
    )
    .unwrap();
    let routes = Router::new()
        .route(
            DISCOVERY_PATH,
            get(|| async {
                sleep(Duration::from_secs(6)).await;
                Json(Discovery {
                    versions: vec![VERSION],
                })
            }),
        )
        .route(
            LOGIN_PATH,
            post(|| async {
                sleep(Duration::from_secs(11)).await;
                StatusCode::SERVICE_UNAVAILABLE
            }),
        );
    let handle = Handle::new();
    let server = axum_server::from_tcp_rustls(listener, tls)
        .unwrap()
        .handle(handle.clone());
    let task = tokio::spawn(server.serve(routes.into_make_service()));
    let result = api
        .login(&LoginRequest {
            login: "alice".into(),
            password: "ctalk-test".into(),
            client_instance_id: Uuid::new_v4(),
        })
        .await;
    handle.shutdown();
    task.await.unwrap().unwrap();
    assert!(matches!(
        result,
        Err(ClientError::Login {
            stage: LoginStage::Authentication,
            failure: LoginFailure::HttpStatus(503),
        })
    ));
}

#[tokio::test]
async fn enforces_tls_trust_websocket_version_and_one_connection_generation() {
    let (server, api) = fixture(settings()).await;
    let input = LoginRequest {
        login: "bob".into(),
        password: "ctalk-test".into(),
        client_instance_id: Uuid::new_v4(),
    };
    api.check_server().await.unwrap();
    assert!(server.state.records.lock().unwrap().is_empty());
    let untrusted = ServerApiClient::new(&server.url(), None).unwrap();
    assert!(matches!(
        untrusted.login(&input).await,
        Err(ClientError::Login {
            stage: LoginStage::Discovery,
            failure: LoginFailure::TlsUntrusted,
        })
    ));
    let wrong_name = ServerApiClient::new(
        &server.url().replace("127.0.0.1", "localhost"),
        Some(server.certificate().as_bytes()),
    )
    .unwrap();
    assert!(matches!(
        wrong_name.check_server().await,
        Err(ClientError::Login {
            stage: LoginStage::Discovery,
            failure: LoginFailure::TlsName,
        })
    ));
    assert!(ServerApiClient::new(&server.url().replace("https://", "http://"), None).is_err());
    assert!(matches!(
        api.rooms("bogus").await,
        Err(ClientError::Remote(ErrorCode::AuthRequired))
    ));
    let session = api.login(&input).await.unwrap();

    let mut roots = rustls::RootCertStore::empty();
    for cert in rustls_pemfile::certs(&mut server.certificate().as_bytes()) {
        roots.add(cert.unwrap()).unwrap();
    }
    let tls = Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth(),
    );
    let address = format!("{}{}", server.url().replace("https://", "wss://"), WS_PATH);
    let connect = |protocol: &'static str| {
        let mut request = address.as_str().into_client_request().unwrap();
        request.headers_mut().insert(
            header::AUTHORIZATION,
            format!("Bearer {}", session.session_token).parse().unwrap(),
        );
        request.headers_mut().insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_static(protocol),
        );
        connect_async_tls_with_config(request, None, false, Some(Connector::Rustls(tls.clone())))
    };
    assert!(
        matches!(connect("ctalk.v99").await, Err(tokio_tungstenite::tungstenite::Error::Http(response)) if response.status() == StatusCode::BAD_REQUEST)
    );
    let (mut first, _) = connect(SUBPROTOCOL).await.unwrap();
    assert!(
        matches!(first.next().await, Some(Ok(WireMessage::Text(json))) if json.contains("ready"))
    );
    let old = generation(&server, session.user.user_id).unwrap();
    let (mut second, _) = connect(SUBPROTOCOL).await.unwrap();
    assert!(
        matches!(second.next().await, Some(Ok(WireMessage::Text(json))) if json.contains("ready"))
    );
    assert_ne!(generation(&server, session.user.user_id).unwrap().1, old.1);
    timeout(Duration::from_secs(2), async {
        while let Some(Ok(frame)) = first.next().await {
            if let WireMessage::Close(Some(frame)) = frame {
                assert_eq!(u16::from(frame.code), CONNECTION_REPLACED);
                return;
            }
        }
        panic!("previous socket did not receive close code");
    })
    .await
    .unwrap();
    // No reader is running on the second socket: no Ping can be answered.
    sleep(Duration::from_millis(550)).await;
    assert!(generation(&server, session.user.user_id).is_none());
    server.shutdown().await.unwrap();
}
