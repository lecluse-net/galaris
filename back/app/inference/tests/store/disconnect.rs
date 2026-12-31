//! Drop a live inference read after PostgreSQL accepts BEGIN, before SQLx sees the reply.
use super::{InferenceState, InferenceStore, PgPool, Uuid};
use sqlx::postgres::PgPoolOptions;
use std::time::Duration;
use tokio::{
    io::{copy, copy_bidirectional},
    net::{TcpListener, TcpStream},
};

pub(super) async fn verify(observer: &PgPool, id: Uuid, attempt: Uuid) {
    for events in [true, false] {
        tokio::time::timeout(
            Duration::from_secs(10),
            interrupt_read(observer, id, attempt, events),
        )
        .await
        .expect("A disconnected reader must release the only pool slot");
    }
}

async fn interrupt_read(observer: &PgPool, id: Uuid, attempt: Uuid, events: bool) {
    // Relay only the first connection. If the pool discards this session,
    // a replacement connects directly to the same disposable database.
    let target = observer.connect_options();
    let relay = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = relay.local_addr().unwrap();
    let connect = PgPoolOptions::new()
        .max_connections(1)
        .test_before_acquire(false)
        .connect_with((*target).clone().host("127.0.0.1").port(local.port()));
    tokio::pin!(connect);
    let (mut client, _) = tokio::select! {
        socket = relay.accept() => socket.unwrap(),
        _ = &mut connect => panic!("Expected a connection through the test relay"),
    };
    let mut database = TcpStream::connect((target.get_host(), target.get_port()))
        .await
        .unwrap();
    let pool = tokio::select! {
        result = &mut connect => result.unwrap(),
        _ = copy_bidirectional(&mut client, &mut database) => panic!("Database handshake interrupted"),
    };
    pool.set_connect_options((*target).clone());
    let store = InferenceStore::new(pool.clone());

    // Forward requests, but hold the first response until select! drops the
    // pending read. No timer or scheduling assumption selects the interruption.
    let (mut request, _) = client.split();
    let (mut reply, mut send) = database.split();
    let mut byte = [0];
    tokio::select! {
        _ = async {
            if events {
                store.read_events(id, attempt, 0, 1).await.unwrap();
            } else {
                store.read(id).await.unwrap();
            }
        } => panic!("Read completed without a database response"),
        _ = copy(&mut request, &mut send) => panic!("Database connection lost"),
        bytes = reply.peek(&mut byte) => assert_eq!(bytes.unwrap(), 1),
    }

    // A leaked transaction silently absorbs the next query, then prevents
    // an independent reader from choosing its own isolation level.
    tokio::join!(
        async {
            let _ = copy_bidirectional(&mut client, &mut database).await;
        },
        async {
            sqlx::query("SELECT 1").execute(&pool).await.unwrap();
            let mut next = pool.begin().await.unwrap();
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
                .execute(&mut *next)
                .await
                .unwrap();
            next.commit().await.unwrap();
            let snapshot = store.read(id).await.unwrap();
            assert_eq!(snapshot.status, InferenceState::Prepared);
            let batch = store.read_events(id, attempt, 0, 1).await.unwrap();
            assert!(batch.events.is_empty());
            pool.close().await;
        }
    );
}
