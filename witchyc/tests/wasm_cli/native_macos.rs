use super::{Command, Fixture, fs};

#[test]
fn macos_native_net_requires_one_explicit_numeric_grant() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("main.wy"),
        r#"fn main(console: Console<Write>, net: Net):
    net.raw_addr_byte(U8.truncate(58))
    net.raw_addr_byte(U8.truncate(58))
    net.raw_addr_byte(U8.truncate(49))
    net.raw_addr_byte(U8.truncate(58))
    net.raw_addr_byte(U8.truncate(49))
    let narrowed = net.raw_only()
    let code = narrowed.raw_status()
    console.print_int(code)
    if code == 0:
        net.raw_addr_byte(U8.truncate(58))
        narrowed.raw_addr_byte(U8.truncate(58))
        narrowed.raw_addr_byte(U8.truncate(58))
        narrowed.raw_addr_byte(U8.truncate(49))
        narrowed.raw_addr_byte(U8.truncate(58))
        narrowed.raw_addr_byte(U8.truncate(50))
        let refused = narrowed.raw_only()
        console.print_int(refused.raw_status())
        let refused_closed = refused.raw_close()
        net.raw_addr_byte(U8.truncate(58))
        net.raw_addr_byte(U8.truncate(49))
        net.raw_addr_byte(U8.truncate(58))
        net.raw_addr_byte(U8.truncate(50))
        let other = net.raw_only()
        console.print_int(other.raw_status())
        let other_closed = other.raw_close()
    let closed = narrowed.raw_close()
"#).unwrap();
    fixture.runtime_program("main.wy", "client", None);
    let client = fixture.0.join("client");
    for grants in [vec![], vec!["--net=invalid/name:1"], vec!["--net=127.0.0.1:1", "--net=127.0.0.1:2"]] {
        let run = Command::new(&client).arg("--output").args(grants).output().unwrap();
        assert_eq!(run.status.code(), Some(2), "{run:?}");
        assert!(run.stdout.is_empty(), "{run:?}");
    }
    for (grant, expected) in [("--net=[::1]:2,[0:0:0:0:0:0:0:1]:1", &b"0\n1\n0\n"[..]),
                              ("--net=[::1]:2", &b"1\n"[..])] {
        let run = Command::new(&client).args(["--output", grant]).output().unwrap();
        assert!(run.status.success(), "{run:?}");
        assert_eq!(run.stdout, expected);
    }
}

fn link_runtime_probe(source: &str, probe: &std::path::Path, flags: &[&str]) {
    let object = probe.with_extension("o");
    let compiled = Command::new(option_env!("RUSTC").unwrap_or("rustc"))
        .args(["--edition=2024", "--crate-type=lib", "--emit=obj", "-Copt-level=2", "-Cpanic=abort"])
        .args(flags)
        .arg(source)
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(compiled.status.success(), "{compiled:?}");
    let mut linker = Command::new(option_env!("WITCHY_NATIVE_SANITIZER_CLANG").unwrap_or("/usr/bin/clang"));
    linker
        .args(["-arch", "arm64", "-Wl,-dead_strip"])
        .args([
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            concat!(env!("OUT_DIR"), "/", env!("WITCHY_NATIVE_ARCHIVE_FILE")),
            #[cfg(witchy_native_sanitized)]
            "--ld-path=/usr/bin/ld",
            #[cfg(witchy_native_sanitized)]
            "-fsanitize=address,undefined",
        ])
        .arg(&object);
    #[cfg(witchy_native_aws_lc)]
    {
        let lib = std::path::Path::new(env!("WITCHY_NATIVE_AWS_LC_INSTALLED")).join("lib");
        linker.arg(lib.join("libaws_lc_fips_0_14_4_crypto.dylib"))
            .args(["-Xlinker", "-rpath", "-Xlinker"]).arg(&lib)
            .arg("-Wl,-dead_strip_dylibs");
    }
    let built = linker
        .arg("-o")
        .arg(probe)
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
}

#[test]
fn macos_native_startup_confines_kernel_resources_and_inherited_descriptors() {
    let fixture = Fixture::new();
    for (grants, flags, expected) in [
        ("0", &[][..], &b""[..]),
        ("1", &["--cfg=console"][..], &b"output\n"[..]),
    ] {
        let probe = fixture.0.join(grants);
        let source = "tests/fixtures/native-sandbox/seatbelt-probe.rs";
        fixture.rust_probe(&probe, source, flags, || link_runtime_probe(source, &probe, flags));

        let run = Command::new(&probe)
            .current_dir(&fixture.0)
            .arg("--output")
            .output()
            .unwrap();
        assert!(run.status.success(), "{run:?}");
        assert_eq!(run.stdout, expected);
        assert!(!fixture.0.join("sandbox-write-probe").exists());

        if !expected.is_empty() {
            let path = fixture.0.join("duplex");
            fs::write(&path, b"private data").unwrap();
            let duplex = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap();
            let refused = Command::new(&probe)
                .arg("--output")
                .stdout(duplex)
                .output()
                .unwrap();
            assert_eq!(refused.status.code(), Some(2));
            assert_eq!(
                refused.stderr,
                b"native sandbox requires write-only stdout or a terminal\n"
            );
            assert_eq!(fs::read(path).unwrap(), b"private data");
        }
    }
}

#[test]
fn macos_native_input_reads_only_when_granted() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.join("main.wy"),
        "fn main(input: Console<Read>, out: Console<Write>):\n    out.print_int(input.next_byte())\n    out.print_int(input.next_run() >> 56)\n    out.print_int(input.next_run())\n",
    ).unwrap();
    fixture.runtime_program("main.wy", "reader", None);
    let reader = fixture.0.join("reader");
    let input = fixture.0.join("input");
    fs::write(&input, b"ab\n").unwrap();

    let denied = Command::new(&reader).arg("--output")
        .stdin(fs::File::open(&input).unwrap()).output().unwrap();
    assert_eq!(denied.status.code(), Some(2), "{denied:?}");
    assert!(denied.stdout.is_empty());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("Console<Read> requires --input"));

    let allowed = Command::new(&reader).args(["--output", "--input-stdin"])
        .stdin(fs::File::open(input).unwrap()).output().unwrap();
    assert!(allowed.status.success(), "{allowed:?}");
    assert_eq!(allowed.stdout, b"97\n2\n0\n");
    let launch = |grant| Command::new(&reader)
        .current_dir(&fixture.0)
        .args(["--output", grant])
        .output()
        .unwrap();
    let named = launch("--input=input");
    assert!(named.status.success(), "{named:?}");
    assert_eq!(named.stdout, allowed.stdout);
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(fixture.0.join("input")).unwrap();
    let identified = |inode| Command::new(&reader)
        .current_dir(&fixture.0)
        .args(["--output", "--input=input"])
        .arg(format!("--input-id={}:{}", metadata.dev(), inode))
        .output()
        .unwrap();
    let matching = identified(metadata.ino());
    assert!(matching.status.success(), "{matching:?}");
    assert_eq!(matching.stdout, allowed.stdout);
    let replaced = identified(metadata.ino() ^ 1);
    assert_eq!(replaced.status.code(), Some(2), "{replaced:?}");
    assert!(replaced.stdout.is_empty());
    std::os::unix::fs::symlink("input", fixture.0.join("input-link")).unwrap();
    let refused = launch("--input=input-link");
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert!(refused.stdout.is_empty());
}

#[test]
fn macos_native_file_reads_from_explicit_grant() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.join("main.wy"),
        r#"fn main(out: Console<Write>, file: File<Read>):
    let mut bytes: [U8; 32] = [U8.truncate(0); 32]
    let count = file.raw_read(bytes.slice_mut())
    out.print_int(count)
    if count == 0:
        file.raw_abandon()
        return
    let closed = file.raw_close()
"#,
    )
    .unwrap();
    fs::write(fixture.0.join("input"), "native file\né\n").unwrap();
    fs::write(fixture.0.join("empty"), b"").unwrap();
    // No size limit: a file past the old 1 MiB snapshot reads as any other.
    fs::File::create(fixture.0.join("large")).unwrap().set_len(8 * 1024 * 1024 + 1).unwrap();
    fs::create_dir(fixture.0.join("dir")).unwrap();
    std::os::unix::fs::symlink("../input", fixture.0.join("dir/link")).unwrap();
    std::os::unix::fs::symlink("dir", fixture.0.join("dir-link")).unwrap();
    fixture.runtime_program("main.wy", "reader", None);
    let reader = fixture.0.join("reader");
    let options = ["--output"];
    let allowed = Command::new(&reader)
        .current_dir(&fixture.0)
        .args(options)
        .arg("--file=input")
        .output()
        .unwrap();
    assert!(allowed.status.success(), "{allowed:?}");
    assert_eq!(allowed.stdout, b"15\n");
    let empty = Command::new(&reader)
        .current_dir(&fixture.0)
        .args(options)
        .arg("--file=empty")
        .output()
        .unwrap();
    assert!(empty.status.success(), "{empty:?}");
    assert_eq!(empty.stdout, b"0\n");
    let large = Command::new(&reader)
        .current_dir(&fixture.0)
        .args(options)
        .arg("--file=large")
        .output()
        .unwrap();
    assert!(large.status.success(), "{large:?}");
    assert_eq!(large.stdout, b"32\n");
    for grant in [None, Some("--file=dir/link"), Some("--file=dir-link/../input"),
                  Some("--file=dir")] {
        let denied = Command::new(&reader)
            .current_dir(&fixture.0)
            .args(options)
            .args(grant)
            .output()
            .unwrap();
        assert_eq!(denied.status.code(), Some(2), "{denied:?}");
        assert!(denied.stdout.is_empty(), "{denied:?}");
    }
}

#[test]
fn macos_native_calls_pass_and_return_wide_aggregates() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.join("main.wy"),
        r#"fn update(values: [U64; 256], increment: [U64; 40], index: U64) -> [U64; 256]:
    let mut result = values
    result[index] = values[0] + increment[39]
    return result

fn main(out: Console<Write>):
    if memory.in_task() || memory.first_word() != 0:
        return
    let values: [U64; 256] = [7; 256]
    let increment: [U64; 40] = [35; 40]
    let result = update(values, increment, 255)
    out.print_int(result[0])
    out.print_int(result[255])
"#,
    )
    .unwrap();
    fixture.runtime_program("main.wy", "wide", None);
    let run = Command::new(fixture.0.join("wide")).arg("--output").output().unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"7\n42\n");
}

// Wait for one line without extending the connection deadline. Reap
// the reader even if the child never announces its listener.
fn listener_notice(
    child: &mut std::process::Child,
    pipe: impl std::io::Read + Send,
    timeout: std::time::Duration,
) -> std::io::Result<String> {
    use std::io::{self, BufRead, BufReader};
    std::thread::scope(|scope| {
        let (send, receive) = std::sync::mpsc::channel();
        scope.spawn(move || {
            let mut line = String::new();
            let read = BufReader::new(pipe.take(256)).read_line(&mut line);
            let _ = send.send(read.map(|_| line));
        });
        receive.recv_timeout(timeout).map_err(|error| {
            let _ = child.kill();
            io::Error::other(format!("waiting for the listener: {error}"))
        })?
    })
}

#[test]
fn macos_native_listener_accepts_on_explicit_endpoint() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::{Duration, Instant};

    let fixture = Fixture::new();
    fs::write(
        fixture.0.join("main.wy"),
        r#"fn main(listener: Listener, out: Console<Write>):
    out.print_int(1)
    let entry = listener.raw_handle() * 256 + 1
    let mut entries: [U64; 2] = [entry, 0]
    let ready = memory.poll(entries.slice_mut())
    if ready != 1 || entries[0] != entry + 4 || entries[1] != 0:
        return
    let socket = listener.raw_accept()
    if socket.raw_status() == 0 && socket.raw_handle() != listener.raw_handle():
        let mut authority: [U8; 32] = [U8.truncate(0); 32]
        let stalled = socket.raw_try_recv(authority.slice_mut())
        let length = socket.raw_accepted_on(authority.slice_mut())
        let address = authority.slice().part(0, length)
        if stalled == 30064771072:
            let wrote = socket.raw_try_send(address)
        let byte = socket.raw_recv_byte()
        let sent = socket.raw_send_byte(U8.truncate(byte + 1))
    let closed = socket.raw_close()
"#,
    )
    .unwrap();
    fixture.runtime_program("main.wy", "server", None);
    let server = fixture.0.join("server");
    let denied = Command::new(&server).arg("--output").output().unwrap();
    assert_eq!(denied.status.code(), Some(2), "{denied:?}");

    let probe = TcpListener::bind("[::1]:0").unwrap();
    let endpoint = probe.local_addr().unwrap();
    drop(probe);
    // This case deliberately grants a specific nonzero port. Start the
    // client only after the process has opened its listener.
    let mut child = Command::new(&server)
        .arg(format!("--listen=::1:{}", endpoint.port()))
        .args(["--output", "--stream-output"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let result = (|| -> std::io::Result<_> {
        let timeout = Duration::from_secs(2);
        let deadline = Instant::now() + timeout;
        let stdout = child.stdout.take().unwrap();
        if listener_notice(&mut child, stdout, timeout)? != "1\n" {
            return Err(std::io::Error::other("incorrect listener readiness marker"));
        }
        let mut peer = TcpStream::connect_timeout(&endpoint, deadline.saturating_duration_since(Instant::now()))?;
        peer.set_read_timeout(Some(timeout))?;
        let mut reply = vec![0; endpoint.to_string().len() + 1];
        let end = reply.len() - 1;
        peer.read_exact(&mut reply[..end])?;
        peer.write_all(b"a")?;
        peer.read_exact(&mut reply[end..])?;
        Ok(reply)
    })();
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().unwrap();
    assert_eq!(result.unwrap(), format!("{endpoint}b").as_bytes());
    assert!(status.success(), "{status}");
}

#[test]
fn macos_native_try_accept_reports_would_block_without_a_peer() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.join("main.wy"),
        r#"fn main(listener: Listener, out: Console<Write>, clock: Clock):
    let socket = listener.raw_try_accept()
    out.print_int(socket.raw_status())
    let closed = socket.raw_close()
    let due = clock.now_ms() + 10
    let timer = clock.raw_timer(due)
    let entry = timer * 256 + 1
    let mut entries: [U64; 2] = [entry, listener.raw_handle() * 256 + 1]
    let ready = memory.poll(entries.slice_mut())
    out.print_int(ready)
    out.print_int(entries[0] - entry)
    clock.raw_timer_end(timer)
"#,
    )
    .unwrap();
    fixture.runtime_program("main.wy", "server", None);
    let run = Command::new(fixture.0.join("server"))
        .args(["--output", "--clock"])
        .arg("--listen=127.0.0.1:0")
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"7\n1\n4\n");
}

// Ask the server for the port it actually owns. Between dropping a
// probe socket and launching the server a second test could take it.
fn with_loopback_server<T>(
    fixture: &Fixture,
    exchange: impl FnOnce(std::net::TcpStream, std::net::SocketAddr, std::time::Duration) -> std::io::Result<T>,
) -> (T, Vec<u8>) {
    use std::io;
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};
    use std::time::{Duration, Instant};

    let mut child = Command::new(fixture.0.join("server"))
        .args(["--output", "--listen=127.0.0.1:0"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let result = (|| {
        let timeout = Duration::from_secs(2);
        let deadline = Instant::now() + timeout;
        let stderr = child.stderr.take().unwrap();
        let line = listener_notice(&mut child, stderr, timeout)?;
        let endpoint = line.strip_prefix("witchy: listening on ")
            .and_then(|text| text.strip_suffix('\n'))
            .and_then(|text| text.parse::<SocketAddr>().ok())
            .filter(|addr| addr.ip() == Ipv4Addr::LOCALHOST && addr.port() != 0)
            .ok_or_else(|| io::Error::other(format!("expected the server's loopback address, got {line:?}")))?;
        let first = TcpStream::connect_timeout(&endpoint, deadline.saturating_duration_since(Instant::now()))?;
        exchange(first, endpoint, timeout)
    })();
    if result.is_err() {
        let _ = child.kill();
    }
    let run = child.wait_with_output().unwrap();
    let reply = result.unwrap_or_else(|error| panic!("loopback exchange: {error}, {run:?}"));
    assert!(run.status.success(), "{run:?}");
    (reply, run.stdout)
}

#[test]
fn macos_native_listener_accepts_again_after_stream_reset() {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::os::fd::AsRawFd;

    #[repr(C)]
    struct Linger {
        enabled: i32,
        seconds: i32,
    }

    unsafe extern "C" {
        fn setsockopt(fd: i32, level: i32, option: i32, value: *const Linger, size: u32) -> i32;
    }

    let fixture = Fixture::new();
    fs::write(
        fixture.0.join("main.wy"),
        r#"fn main(listener: Listener, out: Console<Write>):
    let first = listener.raw_accept()
    let marker: [U8; 1] = [U8.truncate(65)]
    let sent = first.raw_send(marker.slice())
    out.print_int(first.raw_recv_byte())
    let closed_first = first.raw_close()
    let second = listener.raw_accept()
    out.print_int(second.raw_recv_byte())
    let closed_second = second.raw_close()
"#,
    )
    .unwrap();
    fixture.runtime_program("main.wy", "server", None);
    let ((), stdout) = with_loopback_server(&fixture, |mut first, endpoint, timeout| {
        first.set_read_timeout(Some(timeout))?;
        let mut marker = [0];
        first.read_exact(&mut marker)?;
        if marker != *b"A" {
            return Err(std::io::Error::other("incorrect synchronization byte"));
        }
        const SOL_SOCKET: i32 = 0xffff;
        const SO_LINGER: i32 = 0x0080;
        let linger = Linger { enabled: 1, seconds: 0 };
        // Darwin's SO_LINGER with a zero timeout closes the TCP stream with RST.
        if unsafe {
            setsockopt(first.as_raw_fd(), SOL_SOCKET, SO_LINGER, &linger, size_of::<Linger>() as u32)
        } != 0
        {
            return Err(std::io::Error::last_os_error());
        }
        drop(first);
        TcpStream::connect_timeout(&endpoint, timeout)?.write_all(b"Z")
    });
    assert_eq!(stdout, b"257\n90\n");
}

#[test]
fn macos_native_group_wait_distinguishes_two_live_sockets() {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    let fixture = Fixture::new();
    fs::write(
        fixture.0.join("main.wy"),
        r#"fn main(listener: Listener, out: Console<Write>):
    let first = listener.raw_accept()
    let second = listener.raw_accept()
    let group = listener.raw_group()
    let first_slot = group.raw_add(first)
    let second_slot = group.raw_add(second)
    let mut entries: [U64; 2] = [first_slot * 256 + 1, second_slot * 256 + 1]
    out.print_int(group.raw_wait(entries.slice_mut()))
    out.print_int((entries[0] / 4) % 2)
    out.print_int((entries[1] / 4) % 2)
    let second_ready = group.raw_take(second_slot)
    let byte = second_ready.raw_recv_byte()
    let sent = second_ready.raw_send_byte(U8.truncate(byte + 1))
    let closed_second = second_ready.raw_close()
    let first_ready = group.raw_take(first_slot)
    out.print_int(first_ready.raw_recv_byte())
    out.print_int(first_ready.raw_send_byte(U8.truncate(66)))
    let closed_first = first_ready.raw_close()
    let closed_group = group.raw_close()
"#,
    )
    .unwrap();
    fixture.runtime_program("main.wy", "server", None);
    let (reply, stdout) = with_loopback_server(&fixture, |mut first, endpoint, timeout| {
        let mut second = TcpStream::connect_timeout(&endpoint, timeout)?;
        second.set_read_timeout(Some(timeout))?;
        second.write_all(b"Y")?;
        let mut reply = [0];
        second.read_exact(&mut reply)?;
        first.write_all(b"A")?;
        Ok(reply)
    });
    assert_eq!(reply, *b"Z");
    assert_eq!(stdout, b"1\n0\n1\n65\n0\n");
}

#[test]
fn macos_native_directory_opens_only_rooted_regular_files() {
    use std::fmt::Write;
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.0.join("root/nested")).unwrap();
    fs::write(fixture.0.join("root/nested/item"), b"A").unwrap();
    fs::write(fixture.0.join("outside"), b"Z").unwrap();
    fs::write(fixture.0.join("root/nested/skip\nme"), b"").unwrap();
    fs::create_dir(fixture.0.join("root/nested/aaa")).unwrap();
    std::os::unix::fs::symlink("../outside", fixture.0.join("root/link")).unwrap();
    std::os::unix::fs::symlink("nested", fixture.0.join("root/alias")).unwrap();

    let mut source = String::from("fn main(dir: Dir<Read>, out: Console<Write>):\n");
    for (index, path) in ["nested/item", "../outside", "link", "alias/item", "nested", "missing"].iter().enumerate() {
        for byte in path.bytes() {
            writeln!(source, "    dir.raw_path_byte(U8.truncate({byte}))").unwrap();
        }
        writeln!(source, "    let file{index} = dir.raw_open_file()").unwrap();
        writeln!(source, "    if file{index}.raw_status() == 0:").unwrap();
        writeln!(source, "        out.print_int(file{index}.raw_read_byte())").unwrap();
        writeln!(source, "    else:").unwrap();
        writeln!(source, "        out.print_int(file{index}.raw_status())").unwrap();
        writeln!(source, "    let closed{index} = file{index}.raw_close()").unwrap();
    }
    for path in ["nested/item", "nested", "alias", "../outside", "nested/.hidden"] {
        for byte in path.bytes() {
            writeln!(source, "    dir.raw_path_byte(U8.truncate({byte}))").unwrap();
        }
        source.push_str("    out.print_int(dir.raw_probe())\n");
    }
    for byte in b"nested" {
        writeln!(source, "    dir.raw_path_byte(U8.truncate({byte}))").unwrap();
    }
    source.push_str("    let child = dir.raw_open_dir()\n");
    for byte in b"nested/item" {
        writeln!(source, "    dir.raw_path_byte(U8.truncate({byte}))").unwrap();
    }
    for byte in b"item" {
        writeln!(source, "    child.raw_path_byte(U8.truncate({byte}))").unwrap();
    }
    source.push_str(
        r#"    out.print_int(dir.raw_probe())
    let closed = dir.raw_close()
    let leaf = child.raw_open_file()
    out.print_int(leaf.raw_read_byte())
    let leaf_closed = leaf.raw_close()
    let listing = child.raw_open_list()
    let child_closed = child.raw_close()
    let mut byte = listing.raw_read_byte()
    while byte < 256:
        out.print_byte(U8.truncate(byte))
        byte = listing.raw_read_byte()
    let listing_closed = listing.raw_close()
"#,
    );
    fs::write(fixture.0.join("main.wy"), source).unwrap();
    fixture.runtime_program("main.wy", "reader", None);
    let reader = fixture.0.join("reader");
    let denied = Command::new(&reader).arg("--output").output().unwrap();
    assert_eq!(denied.status.code(), Some(2), "{denied:?}");
    fs::write(fixture.0.join("root/nested/.hidden"), b"private").unwrap();
    fs::write(fixture.0.join("root/nested/bad name"), b"private").unwrap();
    let run = Command::new(&reader)
        .current_dir(&fixture.0)
        .args(["--output", "--no-links", "--dir=root"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"65\n2\n2\n2\n4\n1\n1\n2\n0\n0\n1\n1\n65\n.hidden\naaa/\nbad name\nitem\n");
    let restricted = Command::new(&reader)
        .current_dir(&fixture.0)
        .args(["--output", "--dir=root", "--data-only"])
        .output()
        .unwrap();
    assert!(restricted.status.success(), "{restricted:?}");
    assert_eq!(restricted.stdout, b"65\n2\n2\n2\n4\n1\n1\n2\n0\n0\n0\n1\n65\naaa/\nitem\n");
    let denied = Command::new(reader).arg("--data-only").output().unwrap();
    assert_eq!(denied.status.code(), Some(2), "{denied:?}");

}

#[test]
fn macos_native_write_file_commits_only_on_close() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.join("main.wy"),
        r#"fn main(file: File<Write>, input: Console<Read>, out: Console<Write>):
    let bytes: [U8; 2] = [U8.truncate(65), U8.truncate(66)]
    out.print_int(file.raw_write_byte(U8.truncate(33)))
    out.print_int(file.raw_write(bytes.slice()))
    if input.next_byte() == 89:
        out.print_int(file.raw_close())
    else:
        file.raw_abandon()
"#,
    )
    .unwrap();
    fixture.runtime_program("main.wy", "writer", None);
    let target = fixture.0.join("target");
    fs::write(&target, b"old").unwrap();
    fs::write(fixture.0.join("abandon"), b"N").unwrap();
    fs::write(fixture.0.join("commit"), b"Y").unwrap();
    std::os::unix::fs::symlink("target", fixture.0.join("alias")).unwrap();
    let run = |input, grant| {
        Command::new(fixture.0.join("writer"))
            .current_dir(&fixture.0)
            .args(["--output", "--input", grant])
            .stdin(fs::File::open(fixture.0.join(input)).unwrap())
            .output()
            .unwrap()
    };
    let abandoned = run("abandon", "--write-file=target");
    assert!(abandoned.status.success(), "{abandoned:?}");
    assert_eq!(fs::read(&target).unwrap(), b"old");
    let refused = run("commit", "--write-file=alias");
    assert!(refused.status.success(), "{refused:?}");
    assert_eq!(refused.stdout, b"0\n2\n5\n");
    assert_eq!(fs::read(&target).unwrap(), b"old");
    let committed = run("commit", "--write-file=target");
    assert!(committed.status.success(), "{committed:?}");
    assert_eq!(committed.stdout, b"0\n2\n0\n");
    assert_eq!(fs::read(&target).unwrap(), b"!AB");
    assert_eq!(fs::read(&target).unwrap(), b"!AB");
}

#[test]
fn macos_native_write_file_streams_past_the_old_snapshot_size() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.join("main.wy"),
        r#"fn main(file: File<Write>, out: Console<Write>):
    let bytes: [U8; 256] = [U8.truncate(120); 256]
    let mut written = 0
    let mut index = 0
    while index < 12288:
        written = written + file.raw_write(bytes.slice())
        index = index + 1
    out.print_int(written)
    out.print_int(file.raw_close())
"#,
    )
    .unwrap();
    fixture.runtime_program("main.wy", "writer", None);
    let run = Command::new(fixture.0.join("writer"))
        .current_dir(&fixture.0)
        .args(["--output", "--write-file=large"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"3145728\n0\n");
    assert_eq!(fs::metadata(fixture.0.join("large")).unwrap().len(), 3 * 1024 * 1024);
    let leftovers: Vec<_> = fs::read_dir(&fixture.0).unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_string_lossy().starts_with(".witchy-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn macos_native_write_directory_creates_only_under_granted_root() {
    use std::fmt::Write;

    let fixture = Fixture::new();
    fs::create_dir_all(fixture.0.join("root/nested")).unwrap();
    fs::create_dir(fixture.0.join("outside")).unwrap();
    std::os::unix::fs::symlink("../outside", fixture.0.join("root/alias")).unwrap();
    let mut source = String::from("fn main(dir: Dir<Write>, out: Console<Write>):\n");
    for path in ["nested/child", "nested/child", "../outside/child", "alias/child"] {
        for byte in path.bytes() {
            writeln!(source, "    dir.raw_path_byte(U8.truncate({byte}))").unwrap();
        }
        source.push_str("    out.print_int(dir.raw_make_dir())\n");
    }
    for (index, path) in ["nested/child/file", "nested/abandoned", "alias/file"].iter().enumerate() {
        for byte in path.bytes() {
            writeln!(source, "    dir.raw_path_byte(U8.truncate({byte}))").unwrap();
        }
        writeln!(source, "    let file{index} = dir.raw_open_file()").unwrap();
        writeln!(source, "    out.print_int(file{index}.raw_status())").unwrap();
        writeln!(source, "    if file{index}.raw_status() == 0:").unwrap();
        writeln!(source, "        let wrote = file{index}.raw_write_byte(U8.truncate(65))").unwrap();
        if index == 1 {
            writeln!(source, "    file{index}.raw_abandon()").unwrap();
        } else {
            writeln!(source, "    let closed{index} = file{index}.raw_close()").unwrap();
        }
    }
    for byte in b"nested/child/file" {
        writeln!(source, "    dir.raw_path_byte(U8.truncate({byte}))").unwrap();
    }
    source.push_str(
        "    let existing = dir.raw_open_new()\n    let wrote = existing.raw_write_byte(U8.truncate(90))\n    out.print_int(existing.raw_close())\n",
    );
    for (index, path) in ["nested/child/file", "nested/child/appended"].iter().enumerate() {
        for byte in path.bytes() {
            writeln!(source, "    dir.raw_path_byte(U8.truncate({byte}))").unwrap();
        }
        writeln!(source, "    let append{index} = dir.raw_open_append()").unwrap();
        writeln!(source, "    let added{index} = append{index}.raw_write_byte(U8.truncate(66))").unwrap();
        writeln!(source, "    out.print_int(append{index}.raw_close())").unwrap();
    }
    for path in ["nested/to-remove", "nested/to-remove", "nested/child", "alias"] {
        for byte in path.bytes() {
            writeln!(source, "    dir.raw_path_byte(U8.truncate({byte}))").unwrap();
        }
        source.push_str("    out.print_int(dir.raw_remove())\n");
    }
    for target in ["alias/renamed", "nested/child/renamed"] {
        for byte in b"nested/child/appended" {
            writeln!(source, "    dir.raw_path_byte(U8.truncate({byte}))").unwrap();
        }
        source.push_str("    dir.raw_rename_from()\n");
        for byte in target.bytes() {
            writeln!(source, "    dir.raw_path_byte(U8.truncate({byte}))").unwrap();
        }
        source.push_str("    out.print_int(dir.raw_rename())\n");
    }
    for byte in b"nested/child" {
        writeln!(source, "    dir.raw_path_byte(U8.truncate({byte}))").unwrap();
    }
    source.push_str("    let child = dir.raw_open_dir()\n    let closed = dir.raw_close()\n");
    for path in ["../escaped", "grandchild"] {
        for byte in path.bytes() {
            writeln!(source, "    child.raw_path_byte(U8.truncate({byte}))").unwrap();
        }
        source.push_str("    out.print_int(child.raw_make_dir())\n");
    }
    source.push_str("    let child_closed = child.raw_close()\n");
    fs::write(fixture.0.join("main.wy"), source).unwrap();
    fixture.runtime_program("main.wy", "mkdir", None);
    let removable = fixture.0.join("root/nested/to-remove");
    fs::write(&removable, b"remove").unwrap();
    let app = fixture.0.join("mkdir");
    let denied = Command::new(&app)
        .current_dir(&fixture.0)
        .args(["--output", "--dir=root"])
        .output()
        .unwrap();
    assert_eq!(denied.status.code(), Some(2));
    assert!(!fixture.0.join("root/nested/child").exists());
    let run = Command::new(&app)
        .current_dir(&fixture.0)
        .args(["--output", "--write-dir=root"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"0\n6\n2\n5\n0\n0\n2\n6\n0\n0\n0\n1\n4\n4\n5\n0\n2\n0\n");
    assert!(fixture.0.join("root/nested/child").is_dir());
    assert!(!fixture.0.join("outside/child").exists());
    assert_eq!(fs::read(fixture.0.join("root/nested/child/file")).unwrap(), b"AB");
    assert_eq!(fs::read(fixture.0.join("root/nested/child/renamed")).unwrap(), b"B");
    assert!(!fixture.0.join("root/nested/abandoned").exists());
    assert!(!fixture.0.join("outside/file").exists());
    assert!(!fixture.0.join("outside/renamed").exists());
    assert!(!fixture.0.join("root/nested/child/appended").exists());
    assert!(fixture.0.join("root/nested/child/grandchild").is_dir());
    assert!(!fixture.0.join("root/nested/escaped").exists());
    fs::remove_dir_all(fixture.0.join("root/nested/child")).unwrap();
    assert!(!removable.exists());
    fs::write(&removable, b"remove").unwrap();
    let manifest_flags = Command::new(&app)
        .current_dir(&fixture.0)
        .args(["--output", "--dir=root", "--dir-rights=write"])
        .output()
        .unwrap();
    assert!(manifest_flags.status.success(), "{manifest_flags:?}");
    assert_eq!(manifest_flags.stdout, run.stdout);
}

#[test]
fn macos_native_combined_directory_can_read_and_write_one_root() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.0.join("root/a")).unwrap();
    fs::write(fixture.0.join("root/a/b"), b"X").unwrap();
    fs::write(
        fixture.0.join("main.wy"),
        r#"fn read(dir: &Dir<Read>, out: &Console<Write>):
    dir.raw_path_byte(U8.truncate(98))
    let file = dir.raw_open_file()
    out.print_int(file.raw_read_byte())
    let closed = file.raw_close()

fn main(dir: Dir, out: Console<Write>):
    dir.raw_path_byte(U8.truncate(97))
    let child = dir.raw_open_dir()
    let closed = dir.raw_close()
    read(&child, &out)
    child.raw_path_byte(U8.truncate(99))
    out.print_int(child.raw_make_dir())
    let child_closed = child.raw_close()
"#,
    )
    .unwrap();
    fixture.runtime_program("main.wy", "mix", None);
    use std::os::unix::fs::MetadataExt;
    let identity = fs::metadata(fixture.0.join("root")).unwrap();
    let denied = Command::new(fixture.0.join("mix"))
        .current_dir(&fixture.0)
        .args(["--output", "--dir=root", "--dir-rights=read,write", "--no-links", "--data-only"])
        .arg(format!("--dir-id={}:{}", identity.dev(), identity.ino() ^ 1))
        .output()
        .unwrap();
    assert_eq!(denied.status.code(), Some(2), "{denied:?}");
    assert!(!fixture.0.join("root/a/c").exists());
    assert!(!fixture.0.join("root/.witchy-staging").exists());
    let run = Command::new(fixture.0.join("mix"))
        .current_dir(&fixture.0)
        .args(["--output", "--dir=root", "--dir-rights=read,write", "--no-links", "--data-only"])
        .arg(format!("--dir-id={}:{}", identity.dev(), identity.ino()))
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"88\n0\n");
    assert!(fixture.0.join("root/a/c").is_dir());
    assert!(fixture.0.join("root/.witchy-staging").is_dir());
}

#[test]
fn macos_native_grantable_records_require_launch_bindings() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.join("main.wy"),
        r#"grantable capability Policy:
    count: U64
    enabled: Bool

fn main(policy: Policy, out: Console<Write>):
    if policy.enabled:
        out.print_int(policy.count)
"#,
    )
    .unwrap();
    fixture.runtime_program("main.wy", "policy", None);
    let executable = fixture.0.join("policy");
    let run = |grants: &[&str]| Command::new(&executable).arg("--output").args(grants).output().unwrap();
    let allowed = run(&["--grant=Policy.count=42", "--grant=Policy.enabled=true"]);
    assert!(allowed.status.success(), "{allowed:?}");
    assert_eq!(allowed.stdout, b"42\n");
    for refused in [
        run(&["--grant=Policy.enabled=true"]),
        run(&["--grant=Policy.count=42", "--grant=Policy.count=43"]),
        run(&["--grant=Policy.count=18446744073709551616"]),
    ] {
        assert!(!refused.status.success(), "{refused:?}");
        assert!(refused.stdout.is_empty(), "{refused:?}");
    }
}

#[test]
fn macos_native_data_directory_stages_writes_and_refuses_protected_names() {
    use std::fmt::Write;

    let fixture = Fixture::new();
    let root = fixture.0.join("root");
    fs::create_dir(&root).unwrap();
    let mut source = String::from("fn main(dir: Dir<Write>, out: Console<Write>):\n");
    for (index, path) in ["payload.txt", "Main.WY", "witchy.lock"].iter().enumerate() {
        for byte in path.bytes() {
            writeln!(source, "    dir.raw_path_byte(U8.truncate({byte}))").unwrap();
        }
        writeln!(source, "    let file{index} = dir.raw_open_file()").unwrap();
        writeln!(source, "    out.print_int(file{index}.raw_status())").unwrap();
        writeln!(source, "    if file{index}.raw_status() == 0:").unwrap();
        writeln!(source, "        let wrote = file{index}.raw_write_byte(U8.truncate(65))").unwrap();
        writeln!(source, "    let closed{index} = file{index}.raw_close()").unwrap();
    }
    fs::create_dir(root.join("protected")).unwrap();
    fs::write(root.join("protected/Main.WY"), b"source").unwrap();
    for (from, to) in [
        ("payload.txt", "renamed.txt"),
        ("renamed.txt", "witchy.toml"),
        ("protected", "moved"),
    ] {
        for byte in from.bytes() {
            writeln!(source, "    dir.raw_path_byte(U8.truncate({byte}))").unwrap();
        }
        source.push_str("    dir.raw_rename_from()\n");
        for byte in to.bytes() {
            writeln!(source, "    dir.raw_path_byte(U8.truncate({byte}))").unwrap();
        }
        source.push_str("    out.print_int(dir.raw_rename())\n");
    }
    source.push_str("    let done = dir.raw_close()\n");
    fs::write(fixture.0.join("main.wy"), source).unwrap();
    fixture.runtime_program("main.wy", "writer", None);
    let staging = root.join(".witchy-staging");
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(&staging).unwrap();
    let launch = || {
        Command::new(fixture.0.join("writer"))
            .current_dir(&fixture.0)
            .args(["--output", "--dir=root", "--dir-rights=write", "--data-only"])
            .output()
            .unwrap()
    };
    let temporary = staging.join("123-0");
    fs::write(&temporary, b"in flight").unwrap();
    let held = fs::File::open(&staging).unwrap();
    held.lock_shared().unwrap();
    let concurrent = launch();
    assert!(concurrent.status.success(), "{concurrent:?}");
    assert_eq!(fs::read(&temporary).unwrap(), b"in flight");
    // Not by closing it: a process another test is starting may share the open file.
    held.unlock().unwrap();

    let run = launch();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"0\n2\n2\n0\n2\n2\n");
    assert_eq!(fs::read(root.join("renamed.txt")).unwrap(), b"A");
    assert!(!root.join("Main.WY").exists());
    assert!(!root.join("witchy.lock").exists());
    assert_eq!(fs::read_dir(root.join(".witchy-staging")).unwrap().count(), 0);
    fs::write(staging.join("unrecognized"), b"preserve").unwrap();
    let refused = launch();
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert_eq!(fs::read(staging.join("unrecognized")).unwrap(), b"preserve");
}

#[test]
fn macos_native_build_session_publishes_edits_and_refuses_stale_identity() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let fixture = Fixture::new();
    let mut child = Command::new(super::compiler_path())
        .current_dir(&fixture.0)
        .args(["build-session", "main.wy", "-o", "app", "--target=macos-arm64"])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut requests = child.stdin.take().unwrap();
    let mut replies = BufReader::new(child.stdout.take().unwrap());
    let app = fixture.0.join("app");

    for (value, digest) in [(41, "374e9e47d7adaf0f5787fb744457121a24d8cb0735d42dd36af5e44ed7dd3216"), (42, "9fd3e15dc7d9420482eebfcce832fa31f6b449df9146a85d1a15864a7b3354e7")] {
        fs::write(fixture.0.join("main.wy"),
            format!("fn main(out: Console<Write>):\n    out.print_int({value})\n")).unwrap();
        writeln!(requests, "build req{value} {digest}").unwrap();
        let mut reply = String::new();
        replies.read_line(&mut reply).unwrap();
        assert!(reply.contains(r#""schema":"witchy.native-build.v1""#), "{reply}");
        assert!(reply.contains(&format!(r#""request_id":"req{value}""#)), "{reply}");
        let run = Command::new(&app).arg("--output").output().unwrap();
        assert!(run.status.success(), "{run:?}");
        assert_eq!(run.stdout, format!("{value}\n").into_bytes());
    }
    let published = fs::read(&app).unwrap();
    writeln!(requests, "build stale {:064}", 0).unwrap();
    drop(requests);
    assert!(!child.wait().unwrap().success());
    assert_eq!(fs::read(app).unwrap(), published);
}

#[test]
fn macos_native_redirected_output_preserves_full_buffers_and_the_tail() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("main.wy"), r#"fn main(out: Console<Write>):
    let bytes: [U8; 256] = [97; 256]
    for i in 0..257:
        out.print_bytes(bytes.slice())
        out.print_byte(U8.truncate(i))
    out.print_byte(33)
"#).unwrap();
    fixture.runtime_program("main.wy", "bulk", None);
    let executable = fixture.0.join("bulk");
    let mut expected = Vec::new();
    for i in 0..257 {
        expected.extend([b'a'; 256]);
        expected.push(i as u8);
    }
    expected.push(b'!');
    let piped = Command::new(&executable).arg("--output").output().unwrap();
    assert!(piped.status.success(), "{:?}", piped.stderr);
    assert_eq!(piped.stdout, expected);
    let path = fixture.0.join("bytes");
    let saved = Command::new(executable).arg("--output")
        .stdout(fs::File::create(&path).unwrap()).output().unwrap();
    assert!(saved.status.success(), "{:?}", saved.stderr);
    assert_eq!(fs::read(path).unwrap(), expected);
}

#[test]
fn macos_native_plain_output_marks_lines_and_escapes_bytes() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("main.wy"), r#"fn main(out: Console<Write>):
    out.print_byte(U8.truncate(27))
    out.print_byte(U8.truncate(13))
    out.print_byte(U8.truncate(255))
    out.print_byte(U8.truncate(10))
    out.print_int(42)
"#).unwrap();
    fixture.runtime_program("main.wy", "output", None);
    let executable = fixture.0.join("output");
    let denied = Command::new(&executable).args(["--output", "--plain-output"]).output().unwrap();
    assert_eq!(denied.status.code(), Some(2));
    let metered = Command::new(&executable).args(["--output", "--fuel=1000"]).output().unwrap();
    assert_eq!(metered.status.code(), Some(2));
    assert!(metered.stdout.is_empty());
    assert!(String::from_utf8_lossy(&metered.stderr).contains("native instruction fuel is unavailable"));
    let run = Command::new(executable)
        .args(["--output", "--stream-output", "--plain-output"])
        .output().unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"| \\x1b\\x0d\\xff\n| 42\n");
}

#[test]
fn macos_native_public_digests_match_shared_vectors() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("main.wy"), r#"fn main(out: Console<Write>):
    let abc: [U8; 3] = [97, 98, 99]
    let mut small: [U8; 32] = [0; 32]
    let mut wide: [U8; 48] = [0; 48]
    out.print_int(provider.raw_sha256(abc.slice(), small.slice_mut()))
    for index in 0..32:
        out.print_byte(small[index])
    out.print_int(provider.raw_sha256(abc.slice().part(0, 0), small.slice_mut()))
    for index in 0..32:
        out.print_byte(small[index])
    out.print_int(provider.raw_sha384(abc.slice(), wide.slice_mut()))
    for index in 0..48:
        out.print_byte(wide[index])
    out.print_int(provider.raw_sha384(abc.slice(), small.slice_mut()))
"#).unwrap();
    fixture.runtime_program("main.wy", "digests", None);
    #[cfg(witchy_native_aws_lc)]
    {
        let libraries = Command::new("/usr/bin/otool")
            .arg("-L").arg(fixture.0.join("digests")).output().unwrap();
        assert!(libraries.status.success(), "{libraries:?}");
        assert!(String::from_utf8_lossy(&libraries.stdout).contains("libaws_lc_fips"), "{libraries:?}");
    }
    let run = Command::new(fixture.0.join("digests")).arg("--output").output().unwrap();
    assert!(run.status.success(), "{run:?}");
    let expected = include_str!("../fixtures/crypto/sha256.expected");
    let digest = |index| expected.lines().nth(index).unwrap().as_bytes().chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(run.stdout, [b"0\n".to_vec(), digest(0), b"0\n".to_vec(), digest(1), b"0\n".to_vec(), digest(3), b"2\n".to_vec()].concat());
}

#[cfg(witchy_native_aws_lc)]
#[test]
fn macos_native_pkix_checks_identity_and_der_signature() {
    let fixture = Fixture::new();
    let probe = fixture.0.join("pkix");
    link_runtime_probe("tests/fixtures/crypto/pkix-kat/native.rs", &probe, &[]);
    let run = Command::new(&probe).output().unwrap();
    assert!(run.status.success(), "{run:?}");
}

#[cfg(witchy_native_aws_lc)]
#[test]
fn macos_native_p384_agrees_and_rejects_off_curve_points() {
    // The Wasm fixture's exchanges, reporting each passed check by number through the console
    // intrinsic instead of the text library: the subject is native P-384 and its grant, and
    // without the proved library the build needs no proof checker (the library's native builds
    // are the buffered-I/O and Exec tests).
    let mut source = include_str!("../fixtures/crypto/p384-agreement.wy").to_owned();
    let expected = include_str!("../fixtures/crypto/p384-agreement.expected");
    assert!(source.starts_with("import console\n"));
    source.replace_range(.."import console\n".len(), "");
    for (index, line) in expected.lines().enumerate() {
        let call = format!("out.line(\"{line}\")");
        assert_eq!(source.matches(&call).count(), 1, "{call}");
        source = source.replace(&call, &format!("out.print_int({})", index + 1));
    }
    assert!(!source.contains("out.line"));
    let fixture = Fixture::new();
    fs::write(fixture.0.join("main.wy"), source).unwrap();
    fixture.runtime_program("main.wy", "agreement", None);

    let executable = fixture.0.join("agreement");
    let without_rand = Command::new(&executable).arg("--output").output().unwrap();
    assert!(!without_rand.status.success(), "{without_rand:?}");
    assert!(without_rand.stdout.is_empty(), "{without_rand:?}");
    let granted = Command::new(&executable).args(["--output", "--rand"]).output().unwrap();
    assert!(granted.status.success(), "{granted:?}");
    let numbered: String = (1..=expected.lines().count()).map(|n| format!("{n}\n")).collect();
    assert_eq!(String::from_utf8_lossy(&granted.stdout), numbered);
}

#[cfg(witchy_native_aws_lc)]
#[test]
fn macos_native_signer_binds_each_checked_parameter() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("main.wy"), r#"fn main(out: Console<Write>, targets: Signer, root: Signer):
    let mut short: [U8; 1] = [0]
    out.print_int(targets.raw_public_key(short.slice_mut()))
    out.print_int(root.raw_public_key(short.slice_mut()))
"#).unwrap();
    fixture.runtime_program("main.wy", "signers", None);
    fs::write(fixture.0.join("targets-seed"), [1; 32]).unwrap();
    fs::write(fixture.0.join("root-seed"), [2; 32]).unwrap();
    let launch = |bindings: &[&str], root_seed: &str| {
        Command::new("/bin/sh")
            .current_dir(&fixture.0)
            .args(["-c", "exec 3<targets-seed 4<\"$1\"; shift; exec ./signers --output \"$@\"", "signer-fixture"])
            .arg(root_seed)
            .args(bindings)
            .output().unwrap()
    };
    let targets = "--secret-slot=targets:sign/witchy-2/targets:fd:3";
    let root = "--secret-slot=root:sign/witchy-2/root:fd:4";
    let valid = launch(&[root, targets], "root-seed");
    assert!(valid.status.success(), "{valid:?}");
    assert_eq!(valid.stdout, b"2\n2\n");

    for bindings in [
        vec![targets],
        vec![targets, targets, root],
        vec![targets, "--secret-slot=other:sign/witchy-2/root:fd:4"],
    ] {
        let refused = launch(&bindings, "root-seed");
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        assert!(refused.stdout.is_empty(), "{refused:?}");
    }
    let alias = launch(&[targets, root], "targets-seed");
    assert_eq!(alias.status.code(), Some(2), "{alias:?}");
    assert!(alias.stdout.is_empty(), "{alias:?}");
}

#[cfg(witchy_native_aws_lc)]
#[test]
fn macos_native_environment_secrets_are_exclusive_of_env_grants() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("main.wy"), r#"fn main(out: Console<Write>, token: Secret<Reveal>, key: Secret<Seal>, values: Env):
    out.print_int(token.raw_byte(0))
    out.print_int(token.raw_byte(1))
    out.print_int(key.raw_hmac())
    for index in 0..32:
        out.print_byte(U8.truncate(key.raw_digest_byte(index)))
"#).unwrap();
    fixture.runtime_program("main.wy", "secrets", None);
    let launch = |flags: &[&str]| Command::new(fixture.0.join("secrets"))
        .env_clear()
        .env("TOKEN", "A").env("KEY", "demo")
        .arg("--output").args(flags).output().unwrap();
    let reveal = "--secret-slot=token:reveal-bytes:env:TOKEN";
    let seal = "--secret-slot=key:seal:env:KEY";
    let valid = launch(&[reveal, seal, "--env=OTHER=visible"]);
    assert!(valid.status.success(), "{valid:?}");
    let digest = "49611dcdf795fccf2070d8817b36e3b251c6ede27f32481721f8e7c8dac4f776";
    let expected: Vec<_> = digest.as_bytes().chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect();
    assert_eq!(valid.stdout, [b"65\n256\n0\n".as_slice(), &expected].concat());

    for flags in [["--env=KEY", reveal, seal], [reveal, seal, "--env=KEY"]] {
        let refused = launch(&flags);
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        assert!(refused.stdout.is_empty(), "{refused:?}");
        assert!(String::from_utf8_lossy(&refused.stderr).contains("also granted through Env"));
    }
}

#[cfg(witchy_native_aws_lc)]
#[test]
fn macos_native_secret_store_preserves_lookup_rights() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("main.wy"), r#"fn main(out: Console<Write>, store: SecretStore):
    store.raw_name_byte(97)
    let full = store.raw_get()
    out.print_int(full.raw_status())
    out.print_int(full.raw_byte(0))
    store.raw_name_byte(98)
    let refused = store.raw_get()
    out.print_int(refused.raw_status())
    store.raw_name_byte(98)
    let key = store.raw_get_sealed()
    out.print_int(key.raw_status())
    out.print_int(key.raw_hmac())
    for index in 0..32:
        out.print_byte(U8.truncate(key.raw_digest_byte(index)))
    store.raw_name_byte(99)
    let missing = store.raw_get()
    out.print_int(missing.raw_status())
"#).unwrap();
    fixture.runtime_program("main.wy", "secrets", None);
    let run = Command::new(fixture.0.join("secrets"))
        .env_clear()
        .env("a", "visible")
        .args(["--output", "--secret=a", "--secret-seal=b=demo"])
        .output().unwrap();
    assert!(run.status.success(), "{run:?}");
    let digest = "49611dcdf795fccf2070d8817b36e3b251c6ede27f32481721f8e7c8dac4f776";
    let expected: Vec<_> = digest.as_bytes().chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect();
    assert_eq!(run.stdout, [b"0\n118\n2\n0\n0\n".as_slice(), &expected, b"1\n"].concat());
}

#[test]
fn macos_native_buffered_file_copy_preserves_the_old_file_until_commit() {
    use std::io::Read;

    let binding = std::env::var_os("WITCHY_WASM_TEST_READY_BINDING");
    let lean = std::env::var_os("WITCHY_WASM_TEST_LEAN_ROOT");
    if binding.is_none() && lean.is_none() {
        eprintln!("skipped: buffered I/O needs a configured proof checker");
        return;
    }

    let fixture = Fixture::new();
    let input = b"\x00Witchy\xff\n";
    fs::write(fixture.0.join("input"), input).unwrap();
    fs::write(fixture.0.join("output"), b"existing").unwrap();
    fs::write(
        fixture.0.join("copy.wy"),
        include_str!("../fixtures/bufio/files.wy"),
    )
    .unwrap();
    let mut compiler = Command::new(super::compiler_path());
    if let Some(binding) = binding {
        compiler.env("WITCHY_WASM_READY_BINDING", binding);
    }
    if let Some(lean) = lean {
        compiler.env("WITCHY_WASM_LEAN_ROOT", lean);
    }
    let turn = super::share_library_proofs(&mut compiler);
    let built = compiler
        .current_dir(&fixture.0)
        .args(["build", "copy.wy", "-o", "copy", "--target=macos-arm64"])
        .output()
        .unwrap();
    drop(turn);
    assert!(built.status.success(), "{built:?}");

    let run = |flags: &[&str]| {
        Command::new(fixture.0.join("copy"))
            .current_dir(&fixture.0)
            .args(["--allocator", "--output", "--file=input"])
            .args(flags)
            .output()
            .unwrap()
    };
    let missing = run(&[]);
    assert_eq!(missing.status.code(), Some(2), "{missing:?}");
    assert!(missing.stdout.is_empty());
    assert_eq!(fs::read(fixture.0.join("output")).unwrap(), b"existing");

    let mut existing = fs::File::open(fixture.0.join("output")).unwrap();
    let copied = run(&["--write-file=output"]);
    assert!(copied.status.success(), "{copied:?}");
    assert_eq!(copied.stdout, b"copied\n");
    assert_eq!(fs::read(fixture.0.join("output")).unwrap(), input);
    let mut previous_bytes = Vec::new();
    existing.read_to_end(&mut previous_bytes).unwrap();
    assert_eq!(previous_bytes, b"existing");
}

#[test]
fn macos_native_stream_records_entries_and_unicode() {
    let binding = std::env::var_os("WITCHY_WASM_TEST_READY_BINDING");
    let lean = std::env::var_os("WITCHY_WASM_TEST_LEAN_ROOT");
    if binding.is_none() && lean.is_none() {
        eprintln!("skipped: standard library streams need a configured proof checker");
        return;
    }
    let fixture = Fixture::new();
    let root = fixture.0.join("root");
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("sub/file"), b"x").unwrap();
    fs::write(root.join("long name\nwith newline"), b"").unwrap();
    fs::write(root.join("plain"), b"").unwrap();
    fs::write(root.join(".hidden"), b"").unwrap();
    std::os::unix::fs::symlink("../input", root.join("link")).unwrap();
    fs::write(fixture.0.join("stream.wy"), include_str!("../fixtures/bufio/stream.wy")).unwrap();
    let mut compiler = Command::new(super::compiler_path());
    if let Some(binding) = binding {
        compiler.env("WITCHY_WASM_READY_BINDING", binding);
    }
    if let Some(lean) = lean {
        compiler.env("WITCHY_WASM_LEAN_ROOT", lean);
    }
    let turn = super::share_library_proofs(&mut compiler);
    let built = compiler.current_dir(&fixture.0)
        .args(["build", "stream.wy", "-o", "stream", "--target=macos-arm64"])
        .output().unwrap();
    drop(turn);
    assert!(built.status.success(), "{built:?}");
    let run = |extra: &[&str]| {
        Command::new(fixture.0.join("stream")).current_dir(&fixture.0)
            .args(["--allocator", "--output", "--dir=root", "--file=input", "--write-file=output"])
            .args(extra).output().unwrap()
    };
    for input in [b"".as_slice(), b"\n\nabc\r\n\xff\0Z\n\nlast", &[b'x'; 65536]] {
        fs::write(fixture.0.join("input"), input).unwrap();
        let output = run(&[]);
        assert!(output.status.success() && output.stderr.is_empty(), "{output:?}");
        let mut names: Vec<_> = output.stdout.strip_suffix(b"!").unwrap().split(|&b| b == 0).collect();
        names.sort();
        assert_eq!(names, [b"".as_slice(), b".hidden", b"/sub", b"long name\nwith newline", b"plain"]);
        assert_eq!(fs::read(fixture.0.join("output")).unwrap(), input);
    }
    let restricted = run(&["--data-only"]);
    assert!(restricted.status.success(), "{restricted:?}");
    assert!(matches!(&restricted.stdout[..], b"plain\0/sub\0!" | b"/sub\0plain\0!"));
    fs::write(fixture.0.join("input"), [b'x'; 65537]).unwrap();
    fs::write(fixture.0.join("output"), b"original").unwrap();
    let limited = run(&[]);
    assert!(limited.status.success() && limited.stdout.is_empty(), "{limited:?}");
    assert_eq!(fs::read(fixture.0.join("output")).unwrap(), b"original");
}

/// A datagram socket for a granted address exchanges datagrams with that address, is handed
/// nothing another address sends, and is not made for an address the launch did not grant.
#[test]
fn macos_native_datagrams_reach_the_granted_address_alone() {
    use std::net::UdpSocket;
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    let address = format!("127.0.0.1:{}", peer.local_addr().unwrap().port());
    let fixture = Fixture::new();
    let mut source = String::from("fn main(console: Console<Write>, net: Net):\n");
    for byte in address.bytes() { source.push_str(&format!("    net.raw_addr_byte(U8.truncate({byte}))\n")); }
    source.push_str(r#"    let socket = net.raw_datagram()
    console.print_int(socket.raw_status())
    if socket.raw_status() != 0:
        let failed = socket.raw_close()
        return
    let message: [U8; 3] = [97, 98, 99]
    console.print_int(socket.raw_datagram_send(message.slice()))
    let mut buffer: [U8; 2] = [0, 0]
    console.print_int(socket.raw_datagram_recv(buffer.slice_mut()))
    console.print_int(U8.to_u64(buffer[0]) * 1000 + U8.to_u64(buffer[1]))
    let closed = socket.raw_close()
"#);
    fs::write(fixture.0.join("main.wy"), source).unwrap();
    fixture.runtime_program("main.wy", "client", None);
    let client = fixture.0.join("client");
    let echo = std::thread::spawn(move || {
        let mut buffer = [0u8; 64];
        let (count, sender) = peer.recv_from(&mut buffer).unwrap();
        // Not the address the socket was made for: the program is never handed this.
        UdpSocket::bind("127.0.0.1:0").unwrap().send_to(b"zz", sender).unwrap();
        peer.send_to(&buffer[..count].to_ascii_uppercase(), sender).unwrap();
        buffer[..count].to_vec()
    });
    let run = Command::new(&client).args(["--output", &format!("--net={address}")]).output().unwrap();
    assert_eq!(echo.join().unwrap(), b"abc");
    assert!(run.status.success(), "{run:?}");
    // Made; three bytes sent; "ABC" cut off at the two-byte buffer: 'A' and 'B'.
    assert_eq!(run.stdout, b"0\n3\n2\n65066\n", "{run:?}");
    // Another address is granted and this one is not: no socket is made (status 1).
    let other = Command::new(&client).args(["--output", "--net=127.0.0.1:9"]).output().unwrap();
    assert!(other.status.success(), "{other:?}");
    assert_eq!(other.stdout, b"1\n", "{other:?}");
}
