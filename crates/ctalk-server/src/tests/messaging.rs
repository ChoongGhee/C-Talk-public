use super::*;
use axum_server::{tls_rustls::RustlsConfig, Handle};
use ctalk_client::{ClientError, ServerApiClient};
use ctalk_protocol::*;
use futures_util::{SinkExt, StreamExt};
use std::{net::TcpListener, sync::Arc, time::Duration};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    connect_async_tls_with_config,
    tungstenite::{client::IntoClientRequest, Error as WsError, Message},
    Connector, MaybeTlsStream, WebSocketStream,
};

mod account_lifecycle;
mod administration;
mod history_archive;
mod load;
mod organization;
mod room_lifecycle;
mod synchronization;
mod threads;

type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;
const DEADLINE: Duration = Duration::from_secs(5);

async fn login(api: &ServerApiClient, login: &str) -> LoginResponse {
    api.login(&LoginRequest {
        login: login.into(),
        password: PASSWORD.into(),
        client_instance_id: Uuid::new_v4(),
    })
    .await
    .unwrap()
}

async fn socket(
    url: &str,
    tls: &Arc<rustls::ClientConfig>,
    token: &str,
    version: &str,
) -> Result<Client, WsError> {
    socket_with_reads(url, tls, token, version, false).await
}

async fn socket_with_reads(
    url: &str,
    tls: &Arc<rustls::ClientConfig>,
    token: &str,
    version: &str,
    read_updates: bool,
) -> Result<Client, WsError> {
    let mut request = format!("{url}{WS_PATH}").into_client_request()?;
    if read_updates {
        request
            .headers_mut()
            .insert(READ_UPDATES_HEADER, "1".parse().unwrap());
    }
    request.headers_mut().insert(
        header::AUTHORIZATION,
        format!("Bearer {token}").parse().unwrap(),
    );
    request
        .headers_mut()
        .insert(header::SEC_WEBSOCKET_PROTOCOL, version.parse().unwrap());
    let (socket, response) =
        connect_async_tls_with_config(request, None, false, Some(Connector::Rustls(tls.clone())))
            .await?;
    assert_eq!(
        response.headers()[header::SEC_WEBSOCKET_PROTOCOL],
        SUBPROTOCOL
    );
    Ok(socket)
}

async fn next(
    socket: &mut Client,
    mut select: impl FnMut(ServerFrame) -> Option<ServerFrame>,
) -> ServerFrame {
    timeout(DEADLINE, async {
        loop {
            match socket.next().await.unwrap().unwrap() {
                Message::Text(text) => {
                    if let Some(frame) = select(serde_json::from_str(&text).unwrap()) {
                        return frame;
                    }
                }
                Message::Ping(_) => socket.flush().await.unwrap(),
                frame => panic!("unexpected {frame:?}"),
            }
        }
    })
    .await
    .expect("expected WSS frame")
}

async fn ready(socket: &mut Client, id: Uuid) {
    let frame = next(socket, Some).await;
    assert!(matches!(frame,ServerFrame::Ready{session_id,..} if session_id == id));
}

async fn send(socket: &mut Client, command: &Command) {
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command(command.clone()))
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
}

fn command(room: Option<Uuid>, body: CommandBody) -> Command {
    Command {
        command_id: Uuid::new_v4(),
        room_id: room,
        body,
    }
}

fn message(text: &str) -> CommandBody {
    CommandBody::MessageCreate {
        message_id: Uuid::new_v4(),
        text: text.into(),
        reply_to_message_id: None,
        mentions: vec![],
        attachment_ids: vec![],
    }
}

async fn ack(socket: &mut Client, id: Uuid) -> CommandReceipt {
    let ServerFrame::Ack { receipt } = next(socket, |f| {
        matches!(&f,ServerFrame::Ack{receipt} if receipt.command_id==id).then_some(f)
    })
    .await
    else {
        unreachable!()
    };
    receipt
}

async fn submit(socket: &mut Client, room: Option<Uuid>, body: CommandBody) -> CommandReceipt {
    let command = command(room, body);
    send(socket, &command).await;
    ack(socket, command.command_id).await
}

async fn event(socket: &mut Client, id: Uuid) -> (Uuid, Box<RoomEvent>) {
    let ServerFrame::RoomEvent {
        membership_id,
        event,
    } = next(socket, |f| {
        matches!(&f,ServerFrame::RoomEvent{event,..} if event.command_id==Some(id)).then_some(f)
    })
    .await
    else {
        unreachable!()
    };
    (membership_id, event)
}

async fn error(socket: &mut Client, id: Uuid, code: ErrorCode) {
    let frame = next(socket, |f| {
        matches!(&f,ServerFrame::Error{command_id,..} if *command_id==Some(id)).then_some(f)
    })
    .await;
    assert!(
        matches!(&frame,ServerFrame::Error{error,..} if error.code==code),
        "{frame:?}"
    );
}

async fn closed(socket: &mut Client, code: u16) {
    timeout(DEADLINE, async {
        while let Some(Ok(frame)) = socket.next().await {
            if let Message::Close(Some(frame)) = frame {
                assert_eq!(u16::from(frame.code), code);
                return;
            }
        }
        panic!("expected WebSocket close code {code}");
    })
    .await
    .unwrap();
}

struct Network {
    state: auth::State,
    app: Router,
    api: ServerApiClient,
    tls: Arc<rustls::ClientConfig>,
    url: String,
    server: Handle<std::net::SocketAddr>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
    server_tls: RustlsConfig,
}

async fn network(pool: &PgPool) -> Network {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let identity = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let cert = identity.cert.pem();
    let server_tls = RustlsConfig::from_pem(
        cert.as_bytes().to_vec(),
        identity.signing_key.serialize_pem().into_bytes(),
    )
    .await
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let api = ServerApiClient::new(&format!("https://{address}"), Some(cert.as_bytes())).unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(identity.cert.der().clone()).unwrap();
    let tls = Arc::new(
        rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    );
    serve(pool, listener, server_tls, api, tls)
}

fn serve(
    pool: &PgPool,
    listener: TcpListener,
    server_tls: RustlsConfig,
    api: ServerApiClient,
    tls: Arc<rustls::ClientConfig>,
) -> Network {
    let state = auth::State::new(pool.clone(), auth::DuplicateLogin::Reject).unwrap();
    let app = http::router(state.clone());
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let server = Handle::new();
    let task = tokio::spawn(
        axum_server::from_tcp_rustls(listener, server_tls.clone())
            .unwrap()
            .handle(server.clone())
            .serve(app.clone().into_make_service()),
    );
    Network {
        state,
        app,
        api,
        tls,
        url: format!("wss://{address}"),
        server,
        task,
        server_tls,
    }
}

impl Network {
    async fn stop(self) {
        self.state.connections.stop_all();
        self.server.graceful_shutdown(Some(DEADLINE));
        timeout(DEADLINE, self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_wss_messaging_contract(pool: PgPool) {
    for login in ["alice", "bob", "carol"] {
        auth::create_user(&pool, login, login, PASSWORD, Role::User)
            .await
            .unwrap();
    }
    let network = network(&pool).await;
    let Network {
        app, api, tls, url, ..
    } = &network;
    let login = |name: &str| {
        let api = api.clone();
        let input = LoginRequest {
            login: name.into(),
            password: PASSWORD.into(),
            client_instance_id: Uuid::new_v4(),
        };
        async move { api.login(&input).await.unwrap() }
    };
    let alice = login("alice").await;
    let bob = login("bob").await;
    let carol = login("carol").await;
    let at = alice.session_token.as_str();
    let bt = bob.session_token.as_str();
    let ct = carol.session_token.as_str();
    assert!(
        matches!(socket(&url,&tls,at,"ctalk.v99").await,Err(WsError::Http(res)) if res.status()==StatusCode::BAD_REQUEST)
    );
    assert!(
        matches!(socket(&url,&tls,"bogus",SUBPROTOCOL).await,Err(WsError::Http(res)) if res.status()==StatusCode::UNAUTHORIZED)
    );
    let mut a = socket(url, tls, at, SUBPROTOCOL).await.unwrap();
    let mut b = socket(url, tls, bt, SUBPROTOCOL).await.unwrap();
    let mut c = socket(url, tls, ct, SUBPROTOCOL).await.unwrap();
    ready(&mut a, alice.session_id).await;
    ready(&mut b, bob.session_id).await;
    ready(&mut c, carol.session_id).await;
    assert_eq!(api.users(at).await.unwrap().len(), 3);

    let new_group = submit(
        &mut a,
        None,
        CommandBody::RoomCreate {
            kind: RoomKind::Group,
            name: Some("시험 방".into()),
            member_ids: vec![bob.user.user_id],
        },
    )
    .await;
    assert_eq!(new_group.event_seq, Some(Seq(1)));
    let rid = new_group.room_id.unwrap();
    let room = Some(rid);
    let expected_membership = event(&mut b, new_group.command_id).await.0;
    let bob_rooms = api.rooms(bt).await.unwrap();
    assert_eq!(bob_rooms.membership_version, Seq(1));
    assert_eq!(bob_rooms.rooms[0].membership_id, expected_membership);
    assert!(api.rooms(ct).await.unwrap().rooms.is_empty());
    let path = format!("/api/v1/rooms/{rid}/members");
    let allowed: serde_json::Value = decode(
        call(&app, Method::GET, &path, Some(bt), None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(allowed["members"].as_array().unwrap().len(), 2);
    let denied: ErrorBody = decode(
        call(&app, Method::GET, &path, Some(ct), None).await,
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(denied.code, ErrorCode::RoomNotFound);
    let outsider = command(room, message("outside"));
    send(&mut c, &outsider).await;
    error(&mut c, outsider.command_id, ErrorCode::RoomNotFound).await;

    let requested = command(room, message("같은 본문"));
    send(&mut a, &requested).await;
    let (membership, delivered) = event(&mut b, requested.command_id).await;
    let first = ack(&mut a, requested.command_id).await;
    assert_eq!(first.event_id, Some(delivered.event_id));
    assert_eq!(membership, expected_membership);
    assert_eq!(delivered.actor_user_id, Some(alice.user.user_id));
    let original = first.message_id.unwrap();
    let record: (Uuid,String)=sqlx::query_as(
        "SELECT event_id,data->'message'->>'text' FROM room_events WHERE room_id=$1 AND event_seq=$2",
    ).bind(rid).bind(delivered.event_seq.0).fetch_one(&pool).await.unwrap();
    assert_eq!(record, (delivered.event_id, "같은 본문".into()));
    send(&mut a, &requested).await;
    assert_eq!(
        ack(&mut a, requested.command_id).await.event_id,
        first.event_id
    );
    let conflict = Command {
        body: message("different"),
        ..requested.clone()
    };
    send(&mut a, &conflict).await;
    error(&mut a, requested.command_id, ErrorCode::CommandIdConflict).await;
    assert!(
        matches!(api.lookup(at,requested.command_id).await.unwrap(),CommandLookup::Committed{receipt} if receipt.event_id==first.event_id)
    );
    assert!(matches!(
        api.lookup(ct, requested.command_id).await.unwrap(),
        CommandLookup::NotFound
    ));
    assert!(
        timeout(Duration::from_millis(200), c.next()).await.is_err(),
        "outsider received a live frame"
    );
    while let Ok(Some(Ok(Message::Text(frame)))) =
        timeout(Duration::from_millis(100), b.next()).await
    {
        assert!(
            !matches!(serde_json::from_str::<ServerFrame>(&frame).unwrap(),ServerFrame::RoomEvent{event,..}
            if event.command_id==Some(requested.command_id)),
            "retry emitted a second event"
        );
    }

    let reply_body = CommandBody::MessageCreate {
        message_id: Uuid::new_v4(),
        text: "@alice 🔔".into(),
        reply_to_message_id: Some(original),
        mentions: vec![MentionView {
            user_id: alice.user.user_id,
            start: 0,
            end: 6,
        }],
        attachment_ids: vec![],
    };
    let reply = submit(&mut b, room, reply_body).await;
    let received = event(&mut a, reply.command_id).await.1;
    assert!(
        matches!(received.payload,RoomEventBody::MessageCreated{message} if message.reply_to_message_id==Some(original)
        && message.mentions[0].user_id==alice.user.user_id)
    );
    let read = submit(
        &mut b,
        room,
        CommandBody::ReadAdvance {
            last_read_message_seq: Seq(2),
        },
    )
    .await;
    assert_eq!(read.read_state.unwrap().last_read_message_seq, Seq(2));
    assert!(read.event_seq.is_none());
    assert_eq!(api.rooms(bt).await.unwrap().rooms[0].unread_count, 0);
    let read = submit(
        &mut b,
        room,
        CommandBody::ReadAdvance {
            last_read_message_seq: Seq(1),
        },
    )
    .await;
    assert_eq!(read.read_state.unwrap().last_read_message_seq, Seq(2));
    let reaction = |active| CommandBody::ReactionSet {
        message_id: original,
        reaction_id: "thumbs_up".into(),
        active,
    };
    assert!(submit(&mut b, room, reaction(true))
        .await
        .event_id
        .is_some());
    assert!(submit(&mut b, room, reaction(true))
        .await
        .event_id
        .is_none());
    assert!(submit(&mut b, room, reaction(false))
        .await
        .event_id
        .is_some());
    let edit = |text: &str| CommandBody::MessageEdit {
        message_id: original,
        text: text.into(),
        mentions: vec![],
    };
    assert_eq!(
        submit(&mut b, room, edit("거부")).await.error.unwrap().code,
        ErrorCode::Forbidden
    );
    assert!(submit(&mut a, room, edit("변경")).await.event_id.is_some());

    let option = Uuid::new_v4();
    let poll_id = Uuid::new_v4();
    let poll = submit(
        &mut a,
        room,
        CommandBody::PollCreate {
            message_id: poll_id,
            title: "선택".into(),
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
    .await;
    assert!(poll.event_id.is_some());
    let vote = |option_id| CommandBody::PollVote {
        message_id: poll_id,
        option_id,
    };
    assert!(submit(&mut b, room, vote(Some(option)))
        .await
        .event_id
        .is_some());
    assert!(submit(&mut b, room, vote(Some(option)))
        .await
        .event_id
        .is_none());
    assert!(submit(&mut b, room, vote(None)).await.event_id.is_some());
    let close = submit(
        &mut a,
        room,
        CommandBody::PollClose {
            message_id: poll_id,
        },
    )
    .await;
    assert!(close.event_id.is_some());
    assert_eq!(
        submit(&mut b, room, vote(Some(option)))
            .await
            .error
            .unwrap()
            .code,
        ErrorCode::PollClosed
    );
    let deleted = submit(
        &mut a,
        room,
        CommandBody::MessageDelete {
            message_id: poll_id,
        },
    )
    .await;
    assert!(deleted.event_id.is_some());
    let ballot_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM poll_options WHERE room_id=$1 AND message_id=$2")
            .bind(rid)
            .bind(poll_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(ballot_rows, 0);

    let directed = |member| CommandBody::RoomCreate {
        kind: RoomKind::Direct,
        name: None,
        member_ids: vec![member],
    };
    let dm = submit(&mut a, None, directed(bob.user.user_id)).await;
    let same_dm = submit(&mut b, None, directed(alice.user.user_id)).await;
    assert_eq!(dm.room_id, same_dm.room_id);
    assert!(same_dm.event_id.is_none());
    let cross = CommandBody::MessageCreate {
        message_id: Uuid::new_v4(),
        text: "x".into(),
        reply_to_message_id: Some(original),
        mentions: vec![],
        attachment_ids: vec![],
    };
    assert_eq!(
        submit(&mut b, dm.room_id, cross).await.error.unwrap().code,
        ErrorCode::MessageNotFound
    );

    let catch = command(room, message("force-rollback"));
    let head = api
        .rooms(at)
        .await
        .unwrap()
        .rooms
        .into_iter()
        .find(|r| r.room_id == rid)
        .unwrap()
        .head_event_seq;
    sqlx::query("ALTER TABLE room_events ADD CONSTRAINT synthetic_failure CHECK (data->'message'->>'text' <> 'force-rollback')")
        .execute(&pool).await.unwrap();
    send(&mut a, &catch).await;
    error(&mut a, catch.command_id, ErrorCode::Unavailable).await;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM messages WHERE room_id=$1 AND message_id=$2")
            .bind(rid)
            .bind(catch.body.message_id())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 0);
    assert!(matches!(
        api.lookup(at, catch.command_id).await.unwrap(),
        CommandLookup::NotFound
    ));
    sqlx::query("ALTER TABLE room_events DROP CONSTRAINT synthetic_failure")
        .execute(&pool)
        .await
        .unwrap();
    send(&mut a, &catch).await;
    assert_eq!(
        ack(&mut a, catch.command_id).await.event_seq,
        Some(Seq(head.0 + 1))
    );

    let change = |add, remove| CommandBody::RoomMembersSet {
        add_user_ids: add,
        remove_user_ids: remove,
    };
    let kick = submit(&mut a, room, change(vec![], vec![bob.user.user_id])).await;
    assert!(kick.event_id.is_some());
    assert!(matches!(
        api.lookup(bt, reply.command_id).await,
        Err(ClientError::Remote(ErrorCode::RoomNotFound))
    ));
    let denied = command(room, message("removed"));
    send(&mut b, &denied).await;
    error(&mut b, denied.command_id, ErrorCode::RoomNotFound).await;
    let admit = submit(&mut a, room, change(vec![bob.user.user_id], vec![])).await;
    assert_ne!(event(&mut b, admit.command_id).await.0, expected_membership);
    assert!(matches!(
        api.lookup(bt, reply.command_id).await,
        Err(ClientError::Remote(ErrorCode::RoomNotFound))
    ));
    assert!(
        submit(&mut a, room, CommandBody::RoomArchive { archived: true })
            .await
            .event_id
            .is_some()
    );
    assert_eq!(
        submit(&mut b, room, message("archived"))
            .await
            .error
            .unwrap()
            .code,
        ErrorCode::RoomArchived
    );

    // Two senders on the same room serialize different requests without consuming duplicate sequences.
    assert!(
        submit(&mut a, room, CommandBody::RoomArchive { archived: false })
            .await
            .event_id
            .is_some()
    );
    let x = command(room, message("same"));
    let y = command(room, message("same"));
    tokio::join!(send(&mut a, &x), send(&mut b, &y));
    let (x, y) = tokio::join!(ack(&mut a, x.command_id), ack(&mut b, y.command_id));
    assert_ne!(x.message_id, y.message_id);
    assert_eq!((x.event_seq.unwrap().0 - y.event_seq.unwrap().0).abs(), 1);

    let mut newer = socket(url, tls, at, SUBPROTOCOL).await.unwrap();
    ready(&mut newer, alice.session_id).await;
    closed(&mut a, CONNECTION_REPLACED).await;
    api.logout(at).await.unwrap();
    closed(&mut newer, SESSION_ENDED).await;
    drop((a, b, c, newer));
    network.stop().await;
}
