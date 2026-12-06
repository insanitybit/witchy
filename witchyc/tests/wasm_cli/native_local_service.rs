use super::{Command, Fixture, fs};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::os::unix::process::CommandExt;
use std::process::Stdio;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(4);
const SERVICE_FD: i32 = 120;

fn with_service(command: &mut Command, fd: i32) {
    unsafe extern "C" {
        fn dup2(from: i32, to: i32) -> i32;
    }
    assert_ne!(fd, SERVICE_FD);
    // The child has just forked. Use only the descriptor syscall before exec.
    unsafe {
        command.pre_exec(move || {
            if dup2(fd, SERVICE_FD) < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
}

#[test]
fn native_local_service_retires_a_malformed_reply() {
    let fixture = Fixture::new();
    let manifest = format!(
        "[launch]\nversion = 1\n[listen]\nconnection = \"127.0.0.1:0\"\n[local_service]\nservice = \"fd:{SERVICE_FD}\"\n[limits]\nconnections = 3\ndeadline-ms = 5000\nconnection-deadline-ms = 2000\nlocal-service-reply-bytes = 2\nnet-bytes-per-connection = 11\n"
    );
    fs::write(fixture.0.join("service.toml"), manifest).unwrap();
    let source = r#"import local_service

fn main(out: Console<Write>, connection: Socket, service: LocalService) -> Result<(), U64>:
    let request: [U8; 1] = [65; 1]
    var reply: [U8; 2] = [90; 2]
    var failed = false
    match service.exchange(request.slice(), reply.slice_mut()):
        Ok(size):
            out.print_int(size)
        Err(code):
            out.print_int(0)
            failed = true
    out.print_int(U8.to_u64(reply[0]))
    out.print_int(U8.to_u64(reply[1]))
    let closed = connection.raw_close()
    if failed:
        return Err(42)
    return Ok(())
"#;
    fs::write(fixture.0.join("service.wy"), source).unwrap();
    let target = if cfg!(target_os = "macos") {
        "--target=macos-arm64"
    } else {
        "--target=linux-arm64"
    };
    let built = Command::new(super::compiler_path())
        .current_dir(&fixture.0)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .args(["build", "service.wy", "-o", "service", target, "--manifest=service.toml"])
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");

    let binary = fixture.0.join("service");
    let (datagram, _) = UnixDatagram::pair().unwrap();
    let mut rejected = Command::new(&binary);
    with_service(&mut rejected, datagram.as_raw_fd());
    let refused = rejected.output().unwrap();
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert!(refused.stdout.is_empty());

    let (guest, mut peer) = UnixStream::pair().unwrap();
    peer.set_read_timeout(Some(TIMEOUT)).unwrap();
    peer.set_write_timeout(Some(TIMEOUT)).unwrap();
    let log = fixture.0.join("listener.log");
    let mut command = Command::new(binary);
    command
        .stdout(Stdio::piped())
        .stderr(fs::File::create(&log).unwrap());
    with_service(&mut command, guest.as_raw_fd());
    let mut server = command.spawn().unwrap();
    drop(guest);
    let deadline = Instant::now() + TIMEOUT;
    let endpoint: SocketAddr = loop {
        let diagnostics = fs::read_to_string(&log).unwrap();
        if let Some(endpoint) = diagnostics
            .lines()
            .find_map(|line| line.strip_prefix("witchy: listening on "))
        {
            break endpoint.parse().unwrap();
        }
        assert!(
            server.try_wait().unwrap().is_none() && Instant::now() < deadline,
            "{diagnostics}"
        );
        std::thread::sleep(Duration::from_millis(1));
    };
    let connect = || {
        let socket = TcpStream::connect_timeout(&endpoint, TIMEOUT).unwrap();
        socket.set_read_timeout(Some(TIMEOUT)).unwrap();
        socket
    };
    let mut first = connect();
    let mut request = [0; 5];
    peer.read_exact(&mut request).unwrap();
    assert_eq!(request, [0, 0, 0, 1, 65]);
    peer.write_all(&[0, 0, 0, 2, 66, 67]).unwrap();
    assert_eq!(first.read(&mut [0]).unwrap(), 0);

    let mut second = connect();
    peer.read_exact(&mut request).unwrap();
    assert_eq!(request, [0, 0, 0, 1, 65]);
    peer.write_all(&[0, 0, 0, 3]).unwrap();
    assert_eq!(second.read(&mut [0]).unwrap(), 0);
    assert_eq!(
        peer.read(&mut [0]).unwrap(),
        0,
        "the failed service descriptor should be closed"
    );

    let mut third = connect();
    assert_eq!(third.read(&mut [0]).unwrap(), 0);
    let result = server.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{result:?} {}",
        fs::read_to_string(log).unwrap()
    );
    assert_eq!(result.stdout, b"2\n66\n67\n0\n90\n90\n0\n90\n90\n");
    let diagnostics = fs::read_to_string(log).unwrap();
    assert_eq!(diagnostics.matches("a connection's program returned an error").count(), 2, "{diagnostics}");
}
