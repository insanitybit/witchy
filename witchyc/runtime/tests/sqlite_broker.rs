#[path = "../native/sqlite_broker.rs"]
mod sqlite_broker;

use std::{
    fs,
    io::{ErrorKind, Read, Write},
    os::unix::{fs::DirBuilderExt, net::UnixStream},
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};
use witchy_sqlite_scope::{Grant, Rights};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Database(PathBuf);

impl Database {
    fn new() -> Self {
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "witchy-sqlite-broker-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let db = Self(root.join("test.db"));
        fs::File::create(&db.0).unwrap();
        let schema = db.grant(&[("create", "items")]);
        assert_eq!(
            schema
                .execute(
                    b"exec\t\tCREATE TABLE items(value BLOB)\n",
                    b"",
                    b"",
                    16,
                    Instant::now() + Duration::from_secs(1),
                )
                .unwrap(),
            b"\0ok"
        );
        db
    }

    fn grant(&self, roles: &[(&str, &str)]) -> Grant {
        let mut rights = Rights::default();
        for &(role, tables) in roles {
            rights.add(role, tables).unwrap();
        }
        Grant::new(self.0.to_str().unwrap(), rights, &[]).unwrap()
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.0.parent().unwrap());
    }
}

fn frame(plan: &[u8], bindings: &[u8], blob: &[u8], capacity: u32) -> Vec<u8> {
    let lengths = [
        plan.len() as u32,
        bindings.len() as u32,
        blob.len() as u32,
        capacity,
    ];
    let mut bytes = lengths
        .into_iter()
        .flat_map(u32::to_be_bytes)
        .collect::<Vec<_>>();
    bytes.extend_from_slice(plan);
    bytes.extend_from_slice(bindings);
    bytes.extend_from_slice(blob);
    bytes
}

fn reply(channel: &mut UnixStream) -> Vec<u8> {
    let mut length = [0; 4];
    channel.read_exact(&mut length).unwrap();
    let mut payload = vec![0; u32::from_be_bytes(length) as usize];
    channel.read_exact(&mut payload).unwrap();
    payload
}

#[test]
fn bounds_single_use_and_rollback() {
    let database = Database::new();
    let grant = database.grant(&[("read", "items"), ("insert", "items")]);

    let (mut guest, broker) = UnixStream::pair().unwrap();
    guest.write_all(&[0xff; 16]).unwrap();
    let refused = sqlite_broker::serve(broker, &grant, None, None).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::InvalidData);

    let (mut guest, broker) = UnixStream::pair().unwrap();
    let expired = sqlite_broker::serve(broker, &grant, Some(Instant::now()), None).unwrap_err();
    assert_eq!(expired.kind(), ErrorKind::TimedOut);
    assert_eq!(guest.read(&mut [0]).unwrap(), 0);

    let (mut guest, broker) = UnixStream::pair().unwrap();
    let disallowed = b"change\tinsert failed\tINSERT INTO items VALUES (:blob)\nresult\tinvalid\tSELECT name FROM sqlite_schema\n";
    let allowed = b"expect\tbad length\tSELECT length(:blob) = :expected\nchange\tinsert failed\tINSERT INTO items VALUES (:blob)\nresult\tinvalid\tSELECT value FROM items\n";
    guest
        .write_all(&frame(disallowed, b"", b"rolled back", 64))
        .unwrap();
    guest
        .write_all(&frame(allowed, b"expected\tint\t12\n", b"second frame", 64))
        .unwrap();
    sqlite_broker::serve(broker, &grant, None, None).unwrap();
    assert_eq!(reply(&mut guest), [2]);
    match guest.read(&mut [0]) {
        Ok(0) => {}
        Err(error) if error.kind() == ErrorKind::ConnectionReset => {}
        result => panic!("expected the broker to close after one frame, got {result:?}"),
    }

    let (mut guest, broker) = UnixStream::pair().unwrap();
    guest
        .write_all(&frame(allowed, b"expected\tint\t9\n", b"committed", 64))
        .unwrap();
    sqlite_broker::serve(broker, &grant, None, None).unwrap();
    assert_eq!(reply(&mut guest), b"\0committed");
    assert_eq!(guest.read(&mut [0]).unwrap(), 0);

    let report = grant
        .execute(
            b"result\tinvalid\tSELECT value FROM items\n",
            b"",
            b"",
            16,
            Instant::now() + Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(report, b"\0committed");

    let reader = database.grant(&[("read", "items")]);
    let request = frame(b"result\tinvalid\tSELECT value FROM items\n", b"", b"", 64);
    let calls = AtomicUsize::new(0);
    let commit = |_: Instant, waiting: &dyn Fn() -> bool| {
        assert!(waiting());
        calls.fetch_add(1, Ordering::Relaxed);
        true
    };
    let publication = || sqlite_broker::ReservedPublish { expected: b"committed", commit: &commit };
    let (mut guest, broker) = UnixStream::pair().unwrap();
    guest.write_all(&request).unwrap();
    drop(guest);
    assert!(sqlite_broker::serve(broker, &reader, None, Some(publication())).is_err());
    assert_eq!(calls.load(Ordering::Relaxed), 0);

    let (mut guest, broker) = UnixStream::pair().unwrap();
    guest.write_all(&request).unwrap();
    sqlite_broker::serve(broker, &reader, None, Some(publication())).unwrap();
    assert_eq!(reply(&mut guest), b"\0committed");
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}
