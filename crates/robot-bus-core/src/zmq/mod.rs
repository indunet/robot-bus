//! The libzmq operations used by the runtime and broker.

mod ffi;

use std::ffi::{CStr, CString, c_int, c_long, c_short, c_void};
use std::fmt;
use std::marker::PhantomData;
use std::mem::MaybeUninit;
use std::ptr::{self, NonNull};
use std::sync::Arc;

pub const DONTWAIT: c_int = 1;
const ZMQ_IO_THREADS: c_int = 1;
pub const POLLIN: c_short = 1;
pub const POLLOUT: c_short = 2;

/// An error reported by the ZeroMQ transport.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Error(c_int);

impl Error {
    pub const EAGAIN: Self = Self(libc::EAGAIN);
    /// A multipart message was cut off because the peer disconnected.
    ///
    /// Bundled libzmq reports this instead of aborting the process. See
    /// `patch_libzmq_torn_multipart` in the crate build script.
    pub const ECONNRESET: Self = Self(libc::ECONNRESET);
    pub const EFAULT: Self = Self(libc::EFAULT);
    pub const EINTR: Self = Self(libc::EINTR);
    const EINVAL: Self = Self(libc::EINVAL);

    /// Return the errno reported by libzmq.
    pub fn raw_code(self) -> i32 {
        self.0
    }

    fn last() -> Self {
        // SAFETY: This reads the calling thread's libzmq errno.
        Self(unsafe { ffi::zmq_errno() })
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // SAFETY: libzmq returns a non-null, NUL-terminated error string.
        let text = unsafe { CStr::from_ptr(ffi::zmq_strerror(self.0)) };
        write!(f, "{}", text.to_string_lossy())
    }
}

impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;

fn check(result: c_int) -> Result<c_int> {
    if result == -1 {
        Err(Error::last())
    } else {
        Ok(result)
    }
}

#[derive(Clone, Default)]
pub struct Context(Arc<RawContext>);

struct RawContext(NonNull<c_void>);

// SAFETY: libzmq contexts may be shared between threads. The Arc owns the
// context until the last Context and the last Socket have both been dropped.
unsafe impl Send for RawContext {}
unsafe impl Sync for RawContext {}

impl RawContext {
    fn new(io_threads: Option<usize>) -> Self {
        // SAFETY: There are no arguments. A successful call creates a context.
        let raw = NonNull::new(unsafe { ffi::zmq_ctx_new() })
            .unwrap_or_else(|| panic!("creating ZeroMQ context: {}", Error::last()));
        if let Some(threads) = io_threads {
            let threads = c_int::try_from(threads.max(1)).unwrap_or(c_int::MAX);
            // SAFETY: raw is a live context and ZMQ_IO_THREADS takes an int.
            let rc = unsafe { ffi::zmq_ctx_set(raw.as_ptr(), ZMQ_IO_THREADS, threads) };
            assert!(rc == 0, "setting ZeroMQ I/O threads: {}", Error::last());
        }
        Self(raw)
    }
}

impl Default for RawContext {
    fn default() -> Self {
        Self::new(None)
    }
}

impl Drop for RawContext {
    fn drop(&mut self) {
        loop {
            // SAFETY: This owns the context and all sockets have been closed.
            let result = check(unsafe { ffi::zmq_ctx_term(self.0.as_ptr()) });
            if result != Err(Error::EINTR) {
                break;
            }
        }
    }
}

impl Context {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn same_context(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Create a context with `threads` ZeroMQ I/O threads (at least one).
    ///
    /// Every socket in a context shares its I/O threads, and each connection is
    /// served by one of them. A single thread therefore serializes all copies
    /// between sockets and the kernel, which matters for large messages sent to
    /// several peers.
    pub fn with_io_threads(threads: usize) -> Self {
        Self(Arc::new(RawContext::new(Some(threads))))
    }

    pub fn socket(&self, kind: SocketType) -> Result<Socket> {
        // SAFETY: self keeps the context alive, and kind is a stable C constant.
        let raw = NonNull::new(unsafe { ffi::zmq_socket(self.0.0.as_ptr(), kind as c_int) })
            .ok_or_else(Error::last)?;
        Ok(Socket {
            raw,
            _context: self.clone(),
        })
    }
}

#[repr(i32)]
#[derive(Clone, Copy)]
pub enum SocketType {
    PAIR = 0,
    PUB = 1,
    SUB = 2,
    REQ = 3,
    REP = 4,
    DEALER = 5,
    ROUTER = 6,
    XPUB = 9,
    XSUB = 10,
}

pub struct Socket {
    raw: NonNull<c_void>,
    _context: Context,
}

// SAFETY: A socket can move to another thread when it is no longer being used
// by the original thread. It is not Sync, so callers must serialize access.
unsafe impl Send for Socket {}

impl Drop for Socket {
    fn drop(&mut self) {
        // SAFETY: The socket is owned here and its context is still alive.
        unsafe { ffi::zmq_close(self.raw.as_ptr()) };
    }
}

impl Socket {
    pub fn bind(&self, endpoint: &str) -> Result<()> {
        let endpoint = CString::new(endpoint).map_err(|_| Error::EINVAL)?;
        // SAFETY: The socket and NUL-terminated endpoint are valid for the call.
        check(unsafe { ffi::zmq_bind(self.raw.as_ptr(), endpoint.as_ptr()) }).map(drop)
    }

    pub fn connect(&self, endpoint: &str) -> Result<()> {
        let endpoint = CString::new(endpoint).map_err(|_| Error::EINVAL)?;
        // SAFETY: The socket and NUL-terminated endpoint are valid for the call.
        check(unsafe { ffi::zmq_connect(self.raw.as_ptr(), endpoint.as_ptr()) }).map(drop)
    }

    pub fn send(&self, bytes: &[u8], flags: c_int) -> Result<()> {
        // SAFETY: The socket is live and zmq_send copies the supplied slice.
        check(unsafe {
            ffi::zmq_send(self.raw.as_ptr(), bytes.as_ptr().cast(), bytes.len(), flags)
        })
        .map(drop)
    }

    pub fn send_multipart<I>(&self, parts: I, flags: c_int) -> Result<()>
    where
        I: IntoIterator,
        I::Item: AsRef<[u8]>,
    {
        let mut parts = parts.into_iter();
        let Some(mut last) = parts.next() else {
            return Ok(());
        };
        for part in parts {
            self.send(last.as_ref(), flags | ffi::SNDMORE)?;
            last = part;
        }
        self.send(last.as_ref(), flags)
    }

    pub fn send_topic_owned(&self, topic: &[u8], payload: Vec<u8>) -> Result<()> {
        // Small frames favor libzmq's inline/copy path over an allocation and
        // external-buffer bookkeeping. The borrowed API can still reuse buffers.
        if payload.len() < 64 * 1024 {
            return self.send_multipart([topic, payload.as_slice()], 0);
        }
        // Initialize before sending the topic so an allocation failure cannot
        // leave a partial multipart message on the socket.
        let mut message = Message::from_vec(payload)?;
        self.send(topic, ffi::SNDMORE)?;
        self.send_message(&mut message, 0)
    }

    fn send_message(&self, message: &mut Message, flags: c_int) -> Result<()> {
        // SAFETY: On success libzmq consumes the contents and resets the message;
        // on failure it remains owned by the caller. Both states can be closed.
        check(unsafe { ffi::zmq_msg_send(message.0.as_mut_ptr(), self.raw.as_ptr(), flags) })
            .map(drop)
    }

    pub fn recv_bytes(&self, flags: c_int) -> Result<Vec<u8>> {
        Ok(self.recv(flags)?.as_bytes().to_vec())
    }

    pub fn recv_multipart(&self, flags: c_int) -> Result<Vec<Vec<u8>>> {
        // A peer that dies between frames makes libzmq return one ECONNRESET
        // for that message. Skip it and read the next complete one. The bound
        // stops a peer that tears every message from spinning the caller.
        for _ in 0..32 {
            match self.recv_one_multipart(flags) {
                Err(Error::ECONNRESET) => continue,
                other => return other,
            }
        }
        Err(Error::ECONNRESET)
    }

    fn recv_one_multipart(&self, flags: c_int) -> Result<Vec<Vec<u8>>> {
        let mut parts = Vec::new();
        loop {
            let message = self.recv(flags)?;
            let more = message.has_more();
            parts.push(message.as_bytes().to_vec());
            if !more {
                return Ok(parts);
            }
        }
    }

    /// Receive the topic and payload without copying, draining any extra parts.
    pub fn recv_topic(&self, flags: c_int) -> Result<Option<(Message, Message)>> {
        for _ in 0..32 {
            let topic = match self.recv(flags) {
                Err(Error::ECONNRESET) => continue,
                Err(err) => return Err(err),
                Ok(message) => message,
            };
            if !topic.has_more() {
                return Ok(None);
            }
            let payload = match self.recv(flags) {
                Err(Error::ECONNRESET) => continue,
                Err(err) => return Err(err),
                Ok(message) => message,
            };
            let mut more = payload.has_more();
            let mut torn = false;
            while more {
                match self.recv(flags) {
                    Err(Error::ECONNRESET) => {
                        torn = true;
                        break;
                    }
                    Err(err) => return Err(err),
                    Ok(message) => more = message.has_more(),
                }
            }
            if torn {
                continue;
            }
            return Ok(Some((topic, payload)));
        }
        Err(Error::ECONNRESET)
    }

    fn recv(&self, flags: c_int) -> Result<Message> {
        let mut raw = MaybeUninit::uninit();
        // SAFETY: raw has the size and alignment required by zmq_msg_t.
        check(unsafe { ffi::zmq_msg_init(raw.as_mut_ptr()) })?;
        let mut message = Message(raw);
        // SAFETY: The message is initialized and the socket is live.
        check(unsafe { ffi::zmq_msg_recv(message.0.as_mut_ptr(), self.raw.as_ptr(), flags) })?;
        Ok(message)
    }

    fn set_option(&self, option: c_int, bytes: &[u8]) -> Result<()> {
        // SAFETY: The caller supplies the option's native byte representation.
        check(unsafe {
            ffi::zmq_setsockopt(
                self.raw.as_ptr(),
                option,
                bytes.as_ptr().cast(),
                bytes.len(),
            )
        })
        .map(drop)
    }

    fn set_int(&self, option: c_int, value: c_int) -> Result<()> {
        // SAFETY: The integer has the alignment and size required by the option.
        check(unsafe {
            ffi::zmq_setsockopt(
                self.raw.as_ptr(),
                option,
                ptr::from_ref(&value).cast(),
                size_of::<c_int>(),
            )
        })
        .map(drop)
    }

    fn get_int(&self, option: c_int) -> Result<c_int> {
        let mut value: c_int = 0;
        let mut length = size_of::<c_int>();
        // SAFETY: value is an aligned, writable integer of the specified size.
        check(unsafe {
            ffi::zmq_getsockopt(
                self.raw.as_ptr(),
                option,
                ptr::from_mut(&mut value).cast(),
                &mut length,
            )
        })?;
        if length != size_of::<c_int>() {
            return Err(Error::EINVAL);
        }
        Ok(value)
    }

    pub fn set_linger(&self, millis: i32) -> Result<()> {
        self.set_int(ffi::LINGER, millis)
    }

    pub fn set_sndhwm(&self, hwm: i32) -> Result<()> {
        self.set_int(ffi::SNDHWM, hwm)
    }

    pub fn get_sndhwm(&self) -> Result<i32> {
        self.get_int(ffi::SNDHWM)
    }

    pub fn set_rcvhwm(&self, hwm: i32) -> Result<()> {
        self.set_int(ffi::RCVHWM, hwm)
    }

    pub fn get_rcvhwm(&self) -> Result<i32> {
        self.get_int(ffi::RCVHWM)
    }

    pub fn set_rcvtimeo(&self, millis: i32) -> Result<()> {
        self.set_int(ffi::RCVTIMEO, millis)
    }

    #[cfg(test)]
    pub fn get_rcvtimeo(&self) -> Result<i32> {
        self.get_int(ffi::RCVTIMEO)
    }

    pub fn set_sndtimeo(&self, millis: i32) -> Result<()> {
        self.set_int(ffi::SNDTIMEO, millis)
    }

    #[cfg(test)]
    pub fn get_sndtimeo(&self) -> Result<i32> {
        self.get_int(ffi::SNDTIMEO)
    }

    pub fn set_immediate(&self, enabled: bool) -> Result<()> {
        self.set_int(ffi::IMMEDIATE, enabled.into())
    }

    pub fn set_xpub_verbose(&self, enabled: bool) -> Result<()> {
        self.set_int(ffi::XPUB_VERBOSE, enabled.into())
    }

    pub fn set_subscribe(&self, topic: &[u8]) -> Result<()> {
        self.set_option(ffi::SUBSCRIBE, topic)
    }

    pub fn set_unsubscribe(&self, topic: &[u8]) -> Result<()> {
        self.set_option(ffi::UNSUBSCRIBE, topic)
    }

    pub fn set_identity(&self, identity: &[u8]) -> Result<()> {
        self.set_option(ffi::ROUTING_ID, identity)
    }

    pub fn get_last_endpoint(&self) -> Result<std::result::Result<String, Vec<u8>>> {
        let mut bytes = [0; 1024];
        let mut length = bytes.len();
        // SAFETY: libzmq receives a writable byte buffer and its capacity.
        check(unsafe {
            ffi::zmq_getsockopt(
                self.raw.as_ptr(),
                ffi::LAST_ENDPOINT,
                bytes.as_mut_ptr().cast(),
                &mut length,
            )
        })?;
        let endpoint = CStr::from_bytes_with_nul(bytes.get(..length).ok_or(Error::EINVAL)?)
            .map_err(|_| Error::EINVAL)?;
        Ok(String::from_utf8(endpoint.to_bytes().to_vec()).map_err(|err| err.into_bytes()))
    }

    pub fn poll(&self, events: c_short, timeout: i64) -> Result<i32> {
        poll(&mut [self.as_poll_item(events)], timeout)
    }

    pub fn as_poll_item(&self, events: c_short) -> PollItem<'_> {
        PollItem(
            ffi::PollItem {
                socket: self.raw.as_ptr(),
                fd: 0,
                events,
                revents: 0,
            },
            PhantomData,
        )
    }
}

pub struct Message(MaybeUninit<ffi::Message>);

// SAFETY: A message owns its libzmq reference independently of the socket.
// libzmq's shared buffer reference counting and the external free callback
// support release on any thread. Shared Rust access is read-only; sending or
// closing the message requires exclusive access.
unsafe impl Send for Message {}
unsafe impl Sync for Message {}

impl Message {
    pub(super) fn from_vec(payload: Vec<u8>) -> Result<Self> {
        unsafe extern "C" fn free_vec(_: *mut c_void, hint: *mut c_void) {
            // SAFETY: This is the Box transferred by from_vec. libzmq calls
            // this once when it no longer needs the payload.
            drop(unsafe { Box::from_raw(hint.cast::<Vec<u8>>()) });
        }
        debug_assert!(!payload.is_empty());
        let mut payload = Box::new(payload);
        let data = payload.as_mut_ptr().cast();
        let len = payload.len();
        let hint = Box::into_raw(payload);
        let mut raw = MaybeUninit::uninit();
        // SAFETY: The buffer is live and uniquely owned, and hint owns its
        // allocation. A successful init transfers that owner to libzmq.
        let initialized = check(unsafe {
            ffi::zmq_msg_init_data(raw.as_mut_ptr(), data, len, free_vec, hint.cast())
        });
        if let Err(err) = initialized {
            // SAFETY: Failed init did not take ownership or call free_vec.
            drop(unsafe { Box::from_raw(hint) });
            return Err(err);
        }
        Ok(Self(raw))
    }

    fn has_more(&self) -> bool {
        // SAFETY: The message has been initialized.
        unsafe { ffi::zmq_msg_more(self.0.as_ptr()) != 0 }
    }

    pub fn as_bytes(&self) -> &[u8] {
        // SAFETY: In bundled libzmq, zmq_msg_data only reads the message despite
        // taking a mutable C pointer. It may point into this message (inline
        // storage) or to a refcounted buffer. Both remain valid and immutable
        // for the duration of this shared Rust borrow.
        unsafe {
            let raw = self.0.as_ptr();
            let length = ffi::zmq_msg_size(raw);
            if length == 0 {
                return &[];
            }
            std::slice::from_raw_parts(ffi::zmq_msg_data(raw.cast_mut()).cast::<u8>(), length)
        }
    }
}

impl Drop for Message {
    fn drop(&mut self) {
        // SAFETY: This message was successfully initialized and is still owned.
        unsafe { ffi::zmq_msg_close(self.0.as_mut_ptr()) };
    }
}

#[repr(transparent)]
pub struct PollItem<'a>(ffi::PollItem, PhantomData<&'a Socket>);

#[cfg(target_os = "linux")]
impl<'a> PollItem<'a> {
    pub fn readable_fd(fd: std::os::fd::BorrowedFd<'a>) -> Self {
        use std::os::fd::AsRawFd;
        Self(
            ffi::PollItem {
                socket: ptr::null_mut(),
                fd: fd.as_raw_fd(),
                events: POLLIN,
                revents: 0,
            },
            PhantomData,
        )
    }
}

impl PollItem<'_> {
    pub fn is_readable(&self) -> bool {
        self.0.revents & POLLIN != 0
    }
}

pub fn poll(items: &mut [PollItem<'_>], timeout: i64) -> Result<i32> {
    let count = c_int::try_from(items.len()).map_err(|_| Error::EINVAL)?;
    let timeout = if size_of::<c_long>() == size_of::<i64>() {
        timeout
    } else {
        timeout.clamp(i64::from(i32::MIN), i64::from(i32::MAX))
    };
    // SAFETY: PollItem is transparent over the C structure. Its lifetime keeps
    // every socket and file descriptor alive until the poll returns.
    check(unsafe { ffi::zmq_poll(items.as_mut_ptr().cast(), count, timeout as c_long) })
}

pub fn proxy_steerable(
    frontend: &mut Socket,
    backend: &mut Socket,
    control: &mut Socket,
) -> Result<()> {
    proxy(frontend, backend, None, control)
}

pub fn proxy_steerable_with_capture(
    frontend: &mut Socket,
    backend: &mut Socket,
    capture: &mut Socket,
    control: &mut Socket,
) -> Result<()> {
    proxy(frontend, backend, Some(capture), control)
}

fn proxy(
    frontend: &mut Socket,
    backend: &mut Socket,
    capture: Option<&mut Socket>,
    control: &mut Socket,
) -> Result<()> {
    let capture = capture.map_or(ptr::null_mut(), |socket| socket.raw.as_ptr());
    // SAFETY: The live sockets are borrowed exclusively for the call. libzmq
    // accepts a null capture socket when capture is disabled.
    check(unsafe {
        ffi::zmq_proxy_steerable(
            frontend.raw.as_ptr(),
            backend.raw.as_ptr(),
            capture,
            control.raw.as_ptr(),
        )
    })
    .map(drop)
}

pub fn has_ipc() -> bool {
    // SAFETY: The capability is a static, NUL-terminated C string.
    unsafe { ffi::zmq_has(c"ipc".as_ptr()) == 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_thread_count_is_applied_and_clamped_to_one() {
        let io_threads = |context: &Context| {
            // SAFETY: The context is live for the duration of the call.
            unsafe { ffi::zmq_ctx_get(context.0.0.as_ptr(), ZMQ_IO_THREADS) }
        };
        assert_eq!(io_threads(&Context::new()), 1);
        assert_eq!(io_threads(&Context::with_io_threads(3)), 3);
        assert_eq!(io_threads(&Context::with_io_threads(0)), 1);
    }

    #[test]
    fn context_with_extra_io_threads_moves_a_large_message_over_tcp() {
        let context = Context::with_io_threads(4);
        let server = context.socket(SocketType::PAIR).unwrap();
        server.bind("tcp://127.0.0.1:*").unwrap();
        let endpoint = server.get_last_endpoint().unwrap().unwrap();
        let client = context.socket(SocketType::PAIR).unwrap();
        client.connect(&endpoint).unwrap();
        let payload: Vec<u8> = (0..2_000_000u32).map(|i| i as u8).collect();
        client
            .send_multipart([b"t".as_slice(), payload.as_slice()], 0)
            .unwrap();
        server.set_rcvtimeo(5_000).unwrap();
        let frames = server.recv_multipart(0).unwrap();
        assert_eq!(frames, vec![b"t".to_vec(), payload]);
    }

    #[test]
    fn linked_libzmq_version() {
        let (mut major, mut minor, mut patch) = (0, 0, 0);
        // SAFETY: These three output pointers refer to distinct writable ints.
        unsafe { ffi::zmq_version(&mut major, &mut minor, &mut patch) };
        assert_eq!((major, minor, patch), (4, 3, 5));
    }

    #[test]
    fn nonblocking_multipart_preserves_empty_and_large_frames() {
        let context = Context::new();
        let recv = context.socket(SocketType::PAIR).unwrap();
        let send = context.socket(SocketType::PAIR).unwrap();
        let endpoint = "inproc://zmq-multipart-test";
        recv.bind(endpoint).unwrap();
        send.connect(endpoint).unwrap();
        drop(context);

        assert_eq!(recv.recv_multipart(DONTWAIT), Err(Error::EAGAIN));
        let payload = vec![0x8a; 128 * 1024];
        send.send_multipart([b"".as_slice(), &payload, b""], DONTWAIT)
            .unwrap();
        assert_eq!(
            recv.recv_multipart(DONTWAIT).unwrap(),
            [vec![], payload, vec![]],
        );
        assert_eq!(recv.recv_multipart(DONTWAIT), Err(Error::EAGAIN));
    }

    #[test]
    fn owned_topic_keeps_the_same_buffer_alive_across_threads() {
        let context = Context::new();
        let recv = context.socket(SocketType::PAIR).unwrap();
        let send = context.socket(SocketType::PAIR).unwrap();
        let endpoint = "inproc://zmq-owned-topic-test";
        recv.bind(endpoint).unwrap();
        send.connect(endpoint).unwrap();

        let payload = vec![0xa5; 128 * 1024];
        let address = payload.as_ptr() as usize;
        send.send_topic_owned(b"/test", payload).unwrap();
        let (topic, payload) = recv.recv_topic(0).unwrap().unwrap();
        assert_eq!(topic.as_bytes(), b"/test");
        drop((recv, send, context));
        let payload = Arc::new(payload);
        let other = Arc::clone(&payload);
        std::thread::spawn(move || {
            assert_eq!(other.as_bytes().as_ptr() as usize, address);
            assert_eq!(other.as_bytes().len(), 128 * 1024);
            assert!(other.as_bytes().iter().all(|&b| b == 0xa5));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn recv_topic_drains_extra_parts_and_accepts_an_empty_payload() {
        let context = Context::new();
        let recv = context.socket(SocketType::PAIR).unwrap();
        let send = context.socket(SocketType::PAIR).unwrap();
        let endpoint = "inproc://zmq-topic-framing-test";
        recv.bind(endpoint).unwrap();
        send.connect(endpoint).unwrap();
        send.send(b"single", 0).unwrap();
        send.send_multipart([b"topic".as_slice(), b"", b"extra"], 0)
            .unwrap();
        send.send_topic_owned(b"next", vec![7]).unwrap();

        assert!(recv.recv_topic(0).unwrap().is_none());
        let (topic, payload) = recv.recv_topic(0).unwrap().unwrap();
        assert_eq!(topic.as_bytes(), b"topic");
        assert!(payload.as_bytes().is_empty());
        let (topic, payload) = recv.recv_topic(0).unwrap().unwrap();
        assert_eq!(topic.as_bytes(), b"next");
        assert_eq!(payload.as_bytes(), &[7]);
    }

    #[test]
    fn failed_owned_send_leaves_the_message_owned_by_the_caller() {
        let context = Context::new();
        let send = context.socket(SocketType::PAIR).unwrap();
        let mut payload = Message::from_vec(vec![5; 64 * 1024]).unwrap();
        assert_eq!(
            send.send_message(&mut payload, DONTWAIT),
            Err(Error::EAGAIN)
        );
        assert_eq!(payload.as_bytes().len(), 64 * 1024);
        assert_eq!(payload.as_bytes()[0], 5);
    }
}
