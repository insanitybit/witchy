use super::*;
use std::io::Write;

fn input(text: &str, binding: &str) -> Frame {
    let mut request = Frame::new(b'B');
    request.text(text).unwrap();
    request.put(1);
    request.put(0);
    request.text(binding).unwrap();
    request.put(0);
    request.put(0);
    request
}

#[test]
fn identical_requests_still_require_both_client_checks() {
    let source = "fn main(out: Console<Write>):\n    out.print_int(8)\n";
    let change = source.replace("(8)", "(9)");
    let mut state = State::default();
    for (text, permit, hit) in [
        (source, true, false),
        (source, false, true),
        (source, true, true),
        (&change, true, false),
    ] {
        let (client, server) = UnixStream::pair().unwrap();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                input(text, "").send(&client, REQUEST).unwrap();
                let imports = Frame::receive(&client, REQUEST).unwrap();
                let mut fields = imports.open(b'I').unwrap();
                assert_eq!((fields.number().unwrap(), fields.number().unwrap()), (0, 0));
                fields.end().unwrap();
                Frame::new(b'G').send(&client, 1).unwrap();
                let keys = Frame::receive(&client, REQUEST).unwrap();
                assert_eq!(keys.open(b'P').unwrap().number().unwrap(), 0);
                Frame::new(if permit { b'V' } else { b'X' })
                    .send(&client, 1)
                    .unwrap();
                if permit {
                    let (object, times) = receive_object(&client, 1, 0).unwrap();
                    assert_eq!(times.reused_object, hit);
                    let fresh = super::super::compile(text, &[0], None, &|_, _| Ok(()), None, None)
                        .unwrap()
                        .0;
                    assert_eq!(fresh.bytes, object.bytes);
                }
            });
            let compiled = state.build(&server);
            drop(server);
            assert_eq!(compiled.is_ok(), permit);
        });
    }
}

#[test]
fn invalid_or_truncated_requests_cannot_start_work() {
    let mut state = State::default();
    for bad in [0, (REQUEST + 1) as u32, u32::MAX] {
        let (mut client, server) = UnixStream::pair().unwrap();
        client.write_all(&bad.to_be_bytes()).unwrap();
        drop(client);
        assert!(state.build(&server).is_err());
    }
    let (client, server) = UnixStream::pair().unwrap();
    let mut invalid = Frame::new(b'B');
    invalid.text("π").unwrap();
    invalid.put(2);
    invalid.put(0);
    invalid.put(1);
    invalid.text("").unwrap();
    invalid.put(0);
    invalid.put(0);
    invalid.send(&client, REQUEST).unwrap();
    drop(client);
    assert!(state.build(&server).is_err());
    assert!(state.last.is_none());
}
