#[path = "../../../runtime/native/errno.rs"]
mod errno;
#[path = "../../../runtime/native/socket_primitives.rs"]
mod socket_primitives;
#[path = "../../../runtime/native/sys.rs"]
mod sys;

#[test]
fn waits_expire_in_both_directions_on_nonblocking_sockets() {
    use std::{os::fd::AsRawFd, os::unix::net::UnixStream};

    let (socket, peer) = UnixStream::pair().unwrap();
    socket.set_nonblocking(true).unwrap();
    let fd = socket.as_raw_fd();
    // Deadlines belong to the individual poll, leaving the fd nonblocking.
    assert_eq!(socket_primitives::ready(fd, false, 1), 0);
    assert_eq!(socket_primitives::ready(fd, true, 0), 1);
    let data = [0; 8192];
    loop {
        let result = sys::send(fd, &data, 0);
        if result < 0 {
            assert_eq!(std::io::Error::last_os_error().kind(), std::io::ErrorKind::WouldBlock);
            break;
        }
        assert_ne!(result, 0);
    }
    assert_eq!(socket_primitives::ready(fd, true, 1), 0);
    assert_eq!(sys::send(peer.as_raw_fd(), b"x", 0), 1);
    assert_eq!(socket_primitives::ready(fd, false, 1000), 1);
    assert_eq!(socket.read_timeout().unwrap(), None);
    assert_eq!(socket.write_timeout().unwrap(), None);
}

#[test]
fn short_byte_io_preserves_the_unwritten_suffix() {
    use std::{
        fs::{OpenOptions, remove_file},
        os::{
            fd::{AsRawFd, FromRawFd, OwnedFd},
            unix::net::UnixStream,
        },
    };

    let mut fds = [-1; 2];
    assert_eq!(sys::pipe(&mut fds), 0);
    let [reader, writer] = fds.map(|fd| unsafe { OwnedFd::from_raw_fd(fd) });
    assert_eq!(sys::write(writer.as_raw_fd(), b"abc"), 3);
    drop(writer);
    let mut buffer = [0xA5; 8];
    assert_eq!(sys::read(reader.as_raw_fd(), &mut buffer), 3);
    assert_eq!(buffer, [b'a', b'b', b'c', 0xA5, 0xA5, 0xA5, 0xA5, 0xA5]);
    assert_eq!(sys::read(reader.as_raw_fd(), &mut buffer), 0);

    let path = std::env::temp_dir().join(format!("witchy-pread-{}", std::process::id()));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    remove_file(path).unwrap();
    assert_eq!(sys::write(file.as_raw_fd(), b"abcd"), 4);
    buffer.fill(0xA5);
    assert_eq!(sys::pread(file.as_raw_fd(), &mut buffer, 2), 2);
    assert_eq!(buffer, [b'c', b'd', 0xA5, 0xA5, 0xA5, 0xA5, 0xA5, 0xA5]);
    assert_eq!(sys::read(file.as_raw_fd(), &mut buffer), 0);

    let (sender, receiver) = UnixStream::pair().unwrap();
    assert_eq!(sys::send(sender.as_raw_fd(), b"xy", 0), 2);
    drop(sender);
    buffer.fill(0xA5);
    assert_eq!(sys::recv(receiver.as_raw_fd(), &mut buffer, 0), 2);
    assert_eq!(buffer, [b'x', b'y', 0xA5, 0xA5, 0xA5, 0xA5, 0xA5, 0xA5]);
    assert_eq!(sys::recv(receiver.as_raw_fd(), &mut buffer, 0), 0);
}
