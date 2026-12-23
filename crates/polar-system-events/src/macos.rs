//! PSH is a LaunchAgent. Neither an AppKit run loop nor an active desktop
//! window is required. Unlock signals are untrusted hints to recheck access.
use super::*;
use std::ffi::{c_char, c_int, c_void};
use std::os::fd::AsRawFd;
use tokio::io::unix::AsyncFd;

extern "C" {
    fn notify_register_file_descriptor(
        name: *const c_char,
        fd: *mut c_int,
        flags: c_int,
        token: *mut c_int,
    ) -> u32;
    fn notify_cancel(token: c_int) -> u32;
}

struct Subscription(c_int);
impl Drop for Subscription {
    fn drop(&mut self) {
        // SAFETY: token comes from a successful registration. libnotify closes its own fd.
        unsafe {
            notify_cancel(self.0);
        }
    }
}
async fn unlocks(tx: Publisher) {
    let (mut fd, mut token) = (-1, 0);
    // SAFETY: both out pointers are valid and the name is NUL terminated.
    if unsafe {
        notify_register_file_descriptor(
            c"com.apple.sessionagent.screenIsUnlocked".as_ptr(),
            &mut fd,
            0,
            &mut token,
        )
    } != 0
    {
        return;
    }
    let _subscription = Subscription(token);
    // SAFETY: only the duplicate is owned by Tokio. Cancel releases the original.
    let dup = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if dup < 0 {
        return;
    }
    let fd = unsafe { OwnedFd::from_raw_fd(dup) };
    if unsafe { libc::fcntl(dup, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
        return;
    }
    // SAFETY: OwnedFd remains live and exclusive throughout the registration.
    let Ok(socket) = (unsafe { AsyncFd::register(fd) }) else {
        return;
    };
    while let Ok(mut ready) = socket.readable().await {
        match ready.try_io(|s| {
            let mut value = 0_u32;
            // SAFETY: libnotify sends one 32-bit token per notification.
            let count = unsafe { libc::read(s.as_raw_fd(), (&raw mut value).cast(), 4) };
            if count < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(count)
            }
        }) {
            Ok(Ok(4)) => tx.publish(Event::AccessAvailable),
            Err(_) => continue,
            _ => break,
        }
    }
}

fn route_socket() -> io::Result<OwnedFd> {
    // SAFETY: a successful socket call transfers a new descriptor.
    let fd = unsafe { libc::socket(libc::PF_ROUTE, libc::SOCK_RAW, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0
        || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}
pub(super) async fn listen(tx: Publisher, paths: watch::Sender<()>) {
    let _power = Power::register(tx.clone());
    tokio::join!(
        super::monitor::routes(&tx, route_socket(), paths),
        unlocks(tx.clone())
    );
}

type Ptr = *mut c_void;
#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IORegisterForSystemPower(
        context: Ptr,
        port: *mut Ptr,
        callback: extern "C" fn(Ptr, u32, u32, Ptr),
        notifier: *mut u32,
    ) -> u32;
    fn IOAllowPowerChange(connection: u32, notification: isize) -> i32;
    fn IODeregisterForSystemPower(notifier: *mut u32) -> i32;
    fn IOServiceClose(connection: u32) -> i32;
    fn IONotificationPortSetDispatchQueue(port: Ptr, queue: Ptr);
    fn IONotificationPortDestroy(port: Ptr);
    fn dispatch_queue_create(label: *const c_char, attr: Ptr) -> Ptr;
    fn dispatch_sync_f(queue: Ptr, context: Ptr, work: extern "C" fn(Ptr));
    fn dispatch_release(queue: Ptr);
}

struct Context {
    tx: Publisher,
    connection: u32,
}
struct Power {
    context: Box<Context>,
    notifier: u32,
    port: Ptr,
    queue: Ptr,
}
extern "C" fn power_message(ctx: Ptr, _service: u32, kind: u32, arg: Ptr) {
    // SAFETY: the context lives through the last serial-queue callback.
    let c = unsafe { &*ctx.cast::<Context>() };
    match kind {
        0xe0000270 | 0xe0000280 => {
            // Always allow idle and forced sleep immediately.
            unsafe {
                IOAllowPowerChange(c.connection, arg as isize);
            }
            if kind == 0xe0000280 {
                c.tx.publish(Event::Suspended);
            }
        }
        0xe0000300 | 0xe0000290 => {
            c.tx.refresh();
            c.tx.publish(Event::Resumed);
        }
        _ => {}
    }
}
impl Power {
    fn register(tx: Publisher) -> Option<Self> {
        let mut context = Box::new(Context { tx, connection: 0 });
        let mut port = std::ptr::null_mut();
        let mut notifier = 0;
        // SAFETY: storage is stable, and the callback cannot run until the
        // notification port has been associated with our private serial queue.
        unsafe {
            context.connection = IORegisterForSystemPower(
                (&raw mut *context).cast(),
                &mut port,
                power_message,
                &mut notifier,
            );
            if context.connection == 0 {
                return None;
            }
            let queue = dispatch_queue_create(c"polar.power".as_ptr(), std::ptr::null_mut());
            IONotificationPortSetDispatchQueue(port, queue);
            Some(Self {
                context,
                notifier,
                port,
                queue,
            })
        }
    }
}
impl Drop for Power {
    fn drop(&mut self) {
        extern "C" fn drained(_: Ptr) {}
        // SAFETY: run on the monitor thread, never its dispatch queue. Stop new
        // callbacks and drain old ones before freeing the callback context.
        unsafe {
            IODeregisterForSystemPower(&mut self.notifier);
            IONotificationPortDestroy(self.port);
            dispatch_sync_f(self.queue, std::ptr::null_mut(), drained);
            IOServiceClose(self.context.connection);
            dispatch_release(self.queue);
        }
    }
}
