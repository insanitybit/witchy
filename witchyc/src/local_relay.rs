//! Attach a native listener's LocalService grant to a framed request worker.

#[cfg(not(unix))]
fn main() {
    eprintln!("witchy-local-relay requires Unix process and descriptor support");
    std::process::exit(2);
}

#[cfg(unix)]
fn main() {
    relay::main();
}

#[cfg(unix)]
#[path = "local_relay_inputs.rs"]
mod inputs;

#[cfg(unix)]
mod relay {
    use super::inputs::{self, Access, Input};
    use std::env;
    use std::ffi::{OsStr, OsString};
    use std::io::{self, Read, Write};
    use std::os::fd::{AsRawFd, RawFd};
    use std::os::unix::net::{UnixDatagram, UnixStream};
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::time::{Duration, Instant};

    const SERVICE_FD: RawFd = 9;
    const POLL_STEP: Duration = Duration::from_millis(50);
    const DEFAULT_WORKER_TIME: Duration = Duration::from_secs(7);
    const STARTUP_TIME: Duration = Duration::from_secs(10);
    const UNAVAILABLE: &[u8] = b"\x02";
    static SIGNAL: AtomicI32 = AtomicI32::new(0);

    extern "C" fn stop(signal: libc::c_int) {
        SIGNAL.store(signal, Ordering::Relaxed);
    }

    fn running() -> io::Result<()> {
        if SIGNAL.load(Ordering::Relaxed) == 0 {
            Ok(())
        } else {
            Err(io::Error::from(io::ErrorKind::Interrupted))
        }
    }

    fn invalid(message: &'static str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, message)
    }

    pub fn main() {
        for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
            // SAFETY: the handler only stores its argument in a lock-free atomic.
            if unsafe { libc::signal(signal, stop as *const () as libc::sighandler_t) }
                == libc::SIG_ERR
            {
                eprintln!("witchy-local-relay: could not install signal handler");
                std::process::exit(2);
            }
        }
        let args = env::args_os().skip(1).collect::<Vec<_>>();
        let result = if let [mode, args @ ..] = args.as_slice()
            && mode == "open"
        {
            start_with_inputs(args)
        } else {
            serve(&args)
        };
        let signal = SIGNAL.load(Ordering::Relaxed);
        if signal != 0 {
            std::process::exit(128 + signal);
        }
        if let Err(error) = result {
            eprintln!("witchy-local-relay: {error}");
            std::process::exit(2);
        }
    }

    fn bounded(value: &OsStr, maximum: usize) -> io::Result<usize> {
        value
            .to_str()
            .and_then(|text| text.parse().ok())
            .filter(|size| (1..=maximum).contains(size))
            .ok_or_else(|| invalid("invalid frame limit"))
    }

    fn serve(args: &[OsString]) -> io::Result<()> {
        let (worker_time, args) = match args {
            [flag, millis, rest @ ..] if flag == "--worker-deadline-ms" => {
                let millis = bounded(millis, 20_000).map_err(|_| invalid("invalid worker deadline"))?;
                (Duration::from_millis(millis as u64), rest)
            }
            _ => (DEFAULT_WORKER_TIME, args),
        };
        let (inputs, args) = input_arguments(args, false)?;
        let [request_limit, reply_limit, commands @ ..] = args else {
            return Err(invalid(
                "usage: witchy-local-relay [--worker-deadline-ms MS] [--private-input FD MIN MAX PATH] REQUEST_LIMIT REPLY_LIMIT LISTENER [ARG ...] -- HANDLER [ARG ...]",
            ));
        };
        let request_limit = bounded(request_limit, 16 << 20)?;
        // A maintainer inspection can use the full LocalService reply budget.
        let reply_limit = bounded(reply_limit, 20 << 20)?;
        let split = commands
            .iter()
            .position(|arg| arg == "--")
            .ok_or_else(|| invalid("missing handler separator"))?;
        let listener = command(&commands[..split])?;
        let handler = &commands[split + 1..];
        command(handler)?;

        let (mut connection, endpoint) = UnixStream::pair()?;
        let mut server = start_listener(listener, endpoint)?;
        let result = (|| {
            let mut stdout = server
                .0
                .stdout
                .take()
                .ok_or_else(|| invalid("missing listener readiness stream"))?;
            let mut ready = [0; 6];
            read_exact(&mut stdout, &mut ready, Some(Instant::now() + STARTUP_TIME))?;
            if &ready != b"READY\n" || server.0.try_wait()?.is_some() {
                return Err(invalid("listener did not become ready"));
            }
            announce()?;
            serve_requests(
                &mut connection,
                handler,
                &inputs,
                request_limit,
                reply_limit,
                worker_time,
            )
        })();
        // Stop and reap the listener before closing its service connection.
        // Otherwise an interrupted request can observe EOF and send an
        // unavailable response while the relay is shutting down.
        drop(server);
        drop(connection);
        result
    }

    fn start_with_inputs(args: &[OsString]) -> io::Result<()> {
        let (files, args) = input_arguments(args, true)?;
        let [separator, program @ ..] = args else {
            return Err(invalid("missing command after open inputs"));
        };
        if files.is_empty() || separator != "--" {
            return Err(invalid(
                "open requires at least one input followed by -- and a command",
            ));
        }
        let mut next = clean_command(program)?;
        inputs::bind(&mut next, &files)?;
        running()?;
        Err(next.exec())
    }

    fn input_arguments(
        mut args: &[OsString],
        startup: bool,
    ) -> io::Result<(Vec<Input>, &[OsString])> {
        let mut files = Vec::<Input>::new();
        while let Some(access) = args.first().and_then(|flag| match flag.to_str()? {
            "--private-input" => Some(Access::Private),
            "--owner-input" if startup => Some(Access::OwnerControlled),
            "--regular-input" if startup => Some(Access::Regular),
            _ => None,
        }) {
            let [_, descriptor, min, max, path, rest @ ..] = args else {
                return Err(invalid(
                    "worker input needs a descriptor, size bounds, and a path",
                ));
            };
            let descriptor = bounded(descriptor, 8)? as RawFd;
            if descriptor < 6 || files.iter().any(|input| input.descriptor == descriptor) {
                return Err(invalid(
                    "worker input descriptors must be distinct and between 6 and 8",
                ));
            }
            let min = bounded(min, 16 << 20)? as u64;
            let max = bounded(max, 16 << 20)? as u64;
            if min > max {
                return Err(invalid("worker input size bounds are reversed"));
            }
            files.push(Input::pin(descriptor, min..=max, path.into(), access)?);
            args = rest;
        }
        Ok((files, args))
    }

    fn clean_command(args: &[OsString]) -> io::Result<Command> {
        let Some((program, arguments)) = args.split_first() else {
            return Err(invalid("missing program"));
        };
        if !std::path::Path::new(program).is_absolute() {
            return Err(invalid("program path must be absolute"));
        }
        let mut cmd = Command::new(program);
        cmd.args(arguments).env_clear();
        Ok(cmd)
    }

    fn command(args: &[OsString]) -> io::Result<Command> {
        let mut cmd = clean_command(args)?;
        cmd.process_group(0);
        #[cfg(target_os = "linux")]
        {
            let parent = std::process::id() as libc::pid_t;
            // SAFETY: the child uses only Linux process syscalls before exec.
            unsafe {
                cmd.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::getppid() != parent {
                        return Err(io::Error::from(io::ErrorKind::Interrupted));
                    }
                    Ok(())
                });
            }
        }
        Ok(cmd)
    }

    fn start_listener(mut cmd: Command, endpoint: UnixStream) -> io::Result<ProcessGroup> {
        let fd = endpoint.as_raw_fd();
        // SAFETY: the child uses only descriptor syscalls before exec. The
        // parent retains the UnixStream until spawn returns.
        unsafe {
            cmd.pre_exec(move || {
                let result = if fd == SERVICE_FD {
                    libc::fcntl(fd, libc::F_SETFD, 0)
                } else {
                    libc::dup2(fd, SERVICE_FD)
                };
                if result < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .map(ProcessGroup)
    }

    struct ProcessGroup(Child);

    impl Drop for ProcessGroup {
        fn drop(&mut self) {
            let group = -(self.0.id() as libc::pid_t);
            if self.0.try_wait().is_ok_and(|status| status.is_none()) {
                // SAFETY: the child owns its process group and remains unreaped.
                unsafe { libc::kill(group, libc::SIGTERM) };
                std::thread::sleep(Duration::from_millis(100));
                // SAFETY: it has not been reaped and its pid cannot be reused.
                unsafe { libc::kill(group, libc::SIGKILL) };
                let _ = self.0.wait();
            }
        }
    }

    fn announce() -> io::Result<()> {
        let Some(address) = env::var_os("NOTIFY_SOCKET").filter(|value| !value.is_empty()) else {
            return io::stdout().write_all(b"READY\n");
        };
        let socket = UnixDatagram::unbound()?;
        socket.set_write_timeout(Some(Duration::from_secs(1)))?;
        #[cfg(target_os = "linux")]
        if let Some(name) = address
            .as_encoded_bytes()
            .strip_prefix(b"@")
            .filter(|name| !name.is_empty())
        {
            use std::os::linux::net::SocketAddrExt;
            use std::os::unix::net::SocketAddr;
            socket.send_to_addr(b"READY=1", &SocketAddr::from_abstract_name(name)?)?;
            return Ok(());
        }
        if !std::path::Path::new(&address).is_absolute() {
            return Err(invalid("invalid service readiness socket"));
        }
        socket.send_to(b"READY=1", address)?;
        Ok(())
    }

    fn wait_ready(fd: RawFd, events: libc::c_short, deadline: Option<Instant>) -> io::Result<()> {
        loop {
            running()?;
            let left = match deadline {
                Some(end) => end
                    .checked_duration_since(Instant::now())
                    .ok_or(io::ErrorKind::TimedOut)?,
                None => POLL_STEP,
            };
            let mut poll = libc::pollfd {
                fd,
                events,
                revents: 0,
            };
            // SAFETY: poll receives one live descriptor record for the call.
            let ready =
                unsafe { libc::poll(&mut poll, 1, left.min(POLL_STEP).as_millis() as libc::c_int) };
            if ready > 0 {
                return running();
            }
            if ready < 0 {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
        }
    }

    fn read_exact(
        input: &mut (impl Read + AsRawFd),
        mut bytes: &mut [u8],
        deadline: Option<Instant>,
    ) -> io::Result<()> {
        while !bytes.is_empty() {
            wait_ready(input.as_raw_fd(), libc::POLLIN, deadline)?;
            let count = input.read(bytes)?;
            if count == 0 {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
            }
            bytes = &mut bytes[count..];
        }
        Ok(())
    }

    fn serve_requests(
        connection: &mut UnixStream,
        handler: &[OsString],
        inputs: &[Input],
        request_limit: usize,
        reply_limit: usize,
        worker_time: Duration,
    ) -> io::Result<()> {
        connection.set_write_timeout(Some(Duration::from_secs(1)))?;
        loop {
            let mut prefix = [0; 4];
            read_exact(connection, &mut prefix, None)?;
            let size = u32::from_be_bytes(prefix) as usize;
            if !(1..=request_limit).contains(&size) {
                return Err(invalid("invalid request size"));
            }
            let mut request = vec![0; size];
            read_exact(
                connection,
                &mut request,
                Some(Instant::now() + Duration::from_secs(1)),
            )?;
            let reply = dispatch(handler, inputs, &request, reply_limit, worker_time)
                .unwrap_or_else(|_| UNAVAILABLE.to_vec());
            running()?;
            connection.write_all(&(reply.len() as u32).to_be_bytes())?;
            connection.write_all(&reply)?;
        }
    }

    fn dispatch(
        handler: &[OsString],
        inputs: &[Input],
        request: &[u8],
        limit: usize,
        worker_time: Duration,
    ) -> io::Result<Vec<u8>> {
        let mut child = {
            let mut worker = command(handler)?;
            inputs::bind(&mut worker, inputs)?;
            ProcessGroup(
                worker
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()?,
            )
        };
        let mut input = child
            .0
            .stdin
            .take()
            .ok_or_else(|| invalid("missing handler input"))?;
        let mut output = child
            .0
            .stdout
            .take()
            .ok_or_else(|| invalid("missing handler output"))?;
        let fd = input.as_raw_fd();
        // SAFETY: fd is the owned writable end of the child's input pipe.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let deadline = Instant::now() + worker_time;
        std::thread::scope(|scope| {
            let writer = scope.spawn(move || {
                write_request(&mut input, &(request.len() as u32).to_be_bytes(), deadline)?;
                write_request(&mut input, request, deadline)
            });
            let result = collect(&mut child.0, &mut output, limit, deadline);
            // Close all endpoints held by the worker before joining a writer
            // that may still be blocked on a full input pipe.
            drop(child);
            writer
                .join()
                .map_err(|_| invalid("handler input writer failed"))??;
            result
        })
    }

    fn write_request(
        input: &mut std::process::ChildStdin,
        mut request: &[u8],
        deadline: Instant,
    ) -> io::Result<()> {
        while !request.is_empty() {
            wait_ready(input.as_raw_fd(), libc::POLLOUT, Some(deadline))?;
            match input.write(request) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
                Ok(count) => request = &request[count..],
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => (),
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn collect(
        child: &mut Child,
        output: &mut std::process::ChildStdout,
        limit: usize,
        deadline: Instant,
    ) -> io::Result<Vec<u8>> {
        let mut reply = Vec::new();
        let mut buffer = [0; 8192];
        loop {
            wait_ready(output.as_raw_fd(), libc::POLLIN, Some(deadline))?;
            let count = output.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            if reply.len() + count > limit {
                return Err(invalid("handler reply exceeded its limit"));
            }
            reply.extend_from_slice(&buffer[..count]);
        }
        loop {
            running()?;
            if let Some(status) = child.try_wait()? {
                if status.success() && !reply.is_empty() {
                    return Ok(reply);
                }
                return Err(invalid("handler failed"));
            }
            if Instant::now() >= deadline {
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
            std::thread::sleep(POLL_STEP);
        }
    }
}
