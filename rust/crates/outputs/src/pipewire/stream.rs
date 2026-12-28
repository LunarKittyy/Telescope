//! A PipeWire stream of either direction on a shared connection: made with its properties and the formats it offers,
//! and run through a handler that gets the callbacks on the loop thread. The video consumer is one handler, a producer
//! would be another.

use super::connection::Connection;
use super::ffi::{self, CHeld, PwBuffer, SpaHook, StreamEvents, StreamState};
use super::pod::Pod;
use std::cell::{Cell, UnsafeCell};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::Arc;

pub use ffi::{PW_DIRECTION_INPUT, PW_DIRECTION_OUTPUT, PW_STREAM_FLAG_ALLOC_BUFFERS, PW_STREAM_FLAG_AUTOCONNECT, PW_STREAM_FLAG_DRIVER, SPA_ID_INVALID};

/// The stream's cycles run on PipeWire's data thread instead of the loop thread.
const PW_STREAM_FLAG_RT_PROCESS: u32 = 16;

/// What a handler can do to its stream from inside a callback.
pub struct StreamRef {
    lib: &'static ffi::Lib,
    raw: *mut c_void,
}

impl StreamRef {
    /// Replaces the stream's params (formats, then buffer requirements after a format settles).
    pub fn update_params(&self, params: &[Pod]) {
        let mut pointers: Vec<*const u8> = params.iter().map(Pod::as_ptr).collect();
        // SAFETY: raw is the live stream, and the pods outlive the call, which copies them
        unsafe { (self.lib.stream_update_params)(self.raw, pointers.as_mut_ptr(), pointers.len() as u32) };
    }

    /// Changes these of the stream's properties, which everyone who follows its node hears.
    pub fn update_properties(&self, pairs: &[(&str, &str)]) {
        let pairs: Vec<(CString, CString)> = pairs.iter().filter_map(|(k, v)| Some((CString::new(*k).ok()?, CString::new(*v).ok()?))).collect();
        let items: Vec<ffi::SpaDictItem> = pairs.iter().map(|(k, v)| ffi::SpaDictItem { key: k.as_ptr(), value: v.as_ptr() }).collect();
        let dict = ffi::SpaDict { flags: 0, n_items: items.len() as u32, items: items.as_ptr() };
        // SAFETY: raw is the live stream, and the dict and its strings outlive the call, which copies them
        unsafe { (self.lib.stream_update_properties)(self.raw, &dict) };
    }

    /// The next buffer a peer has filled, or null.
    pub fn dequeue(&self) -> *mut PwBuffer {
        // SAFETY: raw is the live stream
        unsafe { (self.lib.stream_dequeue_buffer)(self.raw) }
    }

    /// Takes back every queued buffer that no cycle has handed on yet.
    pub fn flush(&self) {
        // SAFETY: raw is the live stream
        unsafe { (self.lib.stream_flush)(self.raw, false) };
    }

    /// Hands a buffer back.
    ///
    /// # Safety
    /// The buffer must have been dequeued from this stream and not queued since.
    pub unsafe fn queue(&self, buffer: *mut PwBuffer) {
        // SAFETY: raw is the live stream, and the buffer came from it
        unsafe { (self.lib.stream_queue_buffer)(self.raw, buffer) };
    }
}

/// The callbacks of a stream, all on the loop thread. From inside one, `update_params` and `dequeue` are safe, and so is
/// `queue` on an input stream or a driver that has been triggered. A call that made PipeWire run another callback before it
/// returned (activating the stream, say) would find that callback dropped.
/// A dropped `remove_buffer` would be the harmful one, leaving the handler with a buffer whose pool has gone.
pub trait StreamHandler: Send + 'static {
    fn state_changed(&mut self, _stream: &StreamRef, _state: StreamState, _error: Option<String>) {}
    /// A param changed: None for the pod when it was cleared.
    fn param_changed(&mut self, _stream: &StreamRef, _id: u32, _pod: Option<super::pod::ObjectPod>) {}
    fn add_buffer(&mut self, _stream: &StreamRef, _buffer: *mut PwBuffer) {}
    fn remove_buffer(&mut self, _stream: &StreamRef, _buffer: *mut PwBuffer) {}
    fn process(&mut self, _stream: &StreamRef) {}
}

/// Runs a cycle on PipeWire's real-time thread, while the handler's callbacks may run on the loop's.
pub type RealTime = Box<dyn Fn(&StreamRef) + Send + Sync>;

struct Inner {
    stream: StreamRef,
    /// What runs the cycles in place of the handler's `process`.
    real_time: Option<RealTime>,
    handler: UnsafeCell<Box<dyn StreamHandler>>,
    /// Set while a callback holds the handler.
    busy: Cell<bool>,
}

/// Lets the handler go again, on the way out of a callback however it ends.
struct Release<'a>(&'a Cell<bool>);

impl Drop for Release<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// Runs `body` with the handler, unless a callback already holds it.
///
/// # Safety
/// `data` must be the Inner a listener was added with, not yet freed, and this must be on the loop thread or with the loop locked.
unsafe fn with_handler(data: *mut c_void, callback: &str, body: impl FnOnce(&mut dyn StreamHandler, &StreamRef)) {
    guarded(|| {
        // SAFETY: the caller's data is a live Inner, only ever reached through shared references
        let inner = unsafe { &*(data as *const Inner) };
        if inner.busy.replace(true) {
            log::error!("PipeWire ran {callback} while another callback of the stream was running; it was dropped");
            return;
        }
        let _release = Release(&inner.busy);
        // SAFETY: busy was clear, so no other callback holds the handler, and the loop runs one thread at a time
        let handler = unsafe { &mut *inner.handler.get() };
        body(handler.as_mut(), &inner.stream);
    });
}

fn guarded(body: impl FnOnce()) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body));
}

static EVENTS: StreamEvents = StreamEvents {
    version: 2,
    destroy: None,
    state_changed: Some(on_state_changed),
    control_info: std::ptr::null(),
    io_changed: std::ptr::null(),
    param_changed: Some(on_param_changed),
    add_buffer: Some(on_add_buffer),
    remove_buffer: Some(on_remove_buffer),
    process: Some(on_process),
    drained: std::ptr::null(),
    command: std::ptr::null(),
    trigger_done: std::ptr::null(),
};

unsafe extern "C" fn on_state_changed(data: *mut c_void, _old: c_int, state: c_int, error: *const c_char) {
    // SAFETY: data is the Inner the listener was added with, freed only after the stream is destroyed, and error is null or a
    // NUL-terminated string
    unsafe {
        with_handler(data, "state_changed", |handler, stream| {
            let error = (!error.is_null()).then(|| CStr::from_ptr(error).to_string_lossy().into_owned());
            handler.state_changed(stream, StreamState::from_raw(state), error);
        })
    };
}

unsafe extern "C" fn on_param_changed(data: *mut c_void, id: u32, param: *const u8) {
    // SAFETY: as on_state_changed, and param is null or a whole pod for this call
    unsafe {
        with_handler(data, "param_changed", |handler, stream| {
            let pod = super::pod::ObjectPod::from_ptr(param);
            handler.param_changed(stream, id, pod);
        })
    };
}

unsafe extern "C" fn on_add_buffer(data: *mut c_void, buffer: *mut PwBuffer) {
    // SAFETY: as on_state_changed
    unsafe { with_handler(data, "add_buffer", |handler, stream| handler.add_buffer(stream, buffer)) };
}

unsafe extern "C" fn on_remove_buffer(data: *mut c_void, buffer: *mut PwBuffer) {
    // SAFETY: as on_state_changed
    unsafe { with_handler(data, "remove_buffer", |handler, stream| handler.remove_buffer(stream, buffer)) };
}

unsafe extern "C" fn on_process(data: *mut c_void) {
    // SAFETY: as on_state_changed; the two fields read here never change, so another thread may read them too
    let (stream, real_time) = unsafe { (&(*data.cast::<Inner>()).stream, &(*data.cast::<Inner>()).real_time) };
    if let Some(run) = real_time {
        return guarded(|| run(stream));
    }
    // SAFETY: as on_state_changed
    unsafe { with_handler(data, "process", |handler, stream| handler.process(stream)) };
}

/// How a stream is made.
#[derive(Clone, Copy)]
pub struct StreamConfig<'a> {
    pub name: &'a str,
    pub props: &'a [(&'a str, &'a str)],
    /// PW_DIRECTION_INPUT or PW_DIRECTION_OUTPUT.
    pub direction: i32,
    /// The node to connect to, or SPA_ID_INVALID to let the session manager choose.
    pub target: u32,
    pub flags: u32,
}

/// A stream on a connection, ended when dropped.
pub struct Stream {
    connection: Arc<Connection>,
    raw: *mut c_void,
    handle: StreamRef,
    // libpipewire holds pointers to both until the stream is destroyed, which drop does before these go
    _hook: CHeld<SpaHook>,
    _inner: CHeld<Inner>,
}

// SAFETY: the stream is only used with the loop locked, and its handler is Send
unsafe impl Send for Stream {}
// SAFETY: as above, the one method taking &self locks the loop
unsafe impl Sync for Stream {}

impl Stream {
    /// Makes a stream as `config` says, offering `params`, and runs `handler` for it.
    pub fn connect(connection: &Arc<Connection>, config: &StreamConfig, params: &[Pod], handler: Box<dyn StreamHandler>) -> Result<Stream, String> {
        Stream::connect_with(connection, config, params, handler, None)
    }

    /// The same with its cycles run by `real_time`, on PipeWire's own real-time thread: a cycle earlier, and on time on a busy computer.
    pub fn connect_real_time(connection: &Arc<Connection>, config: &StreamConfig, params: &[Pod], handler: Box<dyn StreamHandler>, real_time: RealTime) -> Result<Stream, String> {
        let config = StreamConfig { flags: config.flags | PW_STREAM_FLAG_RT_PROCESS, ..*config };
        Stream::connect_with(connection, &config, params, handler, Some(real_time))
    }

    fn connect_with(connection: &Arc<Connection>, config: &StreamConfig, params: &[Pod], handler: Box<dyn StreamHandler>, real_time: Option<RealTime>) -> Result<Stream, String> {
        let lib = connection.lib();
        let StreamConfig { name, props, direction, target, flags } = *config;
        let name = CString::new(name).map_err(|_| "a stream name has a NUL in it".to_string())?;
        connection.locked(|| {
            // SAFETY: the properties go straight to pw_stream_new, which takes them over
            let props = unsafe { ffi::properties(lib, props) };
            // SAFETY: the core is live while the connection is, and the loop is locked
            let raw = unsafe { (lib.stream_new)(connection.core(), name.as_ptr(), props) };
            if raw.is_null() {
                return Err("PipeWire wouldn't make a stream".to_string());
            }
            let inner = CHeld::new(Inner { stream: StreamRef { lib, raw }, real_time, handler: UnsafeCell::new(handler), busy: Cell::new(false) });
            let hook = CHeld::new(SpaHook::new());
            // SAFETY: the hook and the inner are on the heap and kept in the Stream until the stream is destroyed
            unsafe { (lib.stream_add_listener)(raw, hook.as_ptr(), &EVENTS, inner.as_ptr().cast::<c_void>()) };
            let mut pointers: Vec<*const u8> = params.iter().map(Pod::as_ptr).collect();
            // SAFETY: the stream is live and the pods outlive the call, which copies them
            let result = unsafe { (lib.stream_connect)(raw, direction, target, flags, pointers.as_mut_ptr(), pointers.len() as u32) };
            if result < 0 {
                // SAFETY: the stream is live and destroyed once
                unsafe { (lib.stream_destroy)(raw) };
                return Err(format!("PipeWire wouldn't connect the stream ({})", std::io::Error::from_raw_os_error(-result)));
            }
            Ok(Stream { connection: connection.clone(), raw, handle: StreamRef { lib, raw }, _hook: hook, _inner: inner })
        })
    }

    /// Runs `body` with the loop locked and the stream to call into, for a short moment: the loop thread's callbacks wait while it runs.
    pub fn locked<R>(&self, body: impl FnOnce(&StreamRef) -> R) -> R {
        self.connection.locked(|| body(&self.handle))
    }

    /// Asks a driving stream for a cycle (what a lazy or timed producer does when it has a frame).
    pub fn trigger_process(&self) {
        let lib = self.connection.lib();
        self.connection.locked(|| {
            // SAFETY: the stream is live and the loop is locked
            unsafe { (lib.stream_trigger_process)(self.raw) };
        });
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let lib = self.connection.lib();
        // pw_stream_trigger_process only queues its work to the loop thread, which would find the stream gone. The drain covers the data
        // loop only while that is the main loop: one made with connect_real_time isn't ever triggered, and destroying it waits for its data loop
        self.connection.drain_queue();
        self.connection.locked(|| {
            // SAFETY: the stream is live and destroyed once, with the loop locked so no callback is running
            unsafe { (lib.stream_destroy)(self.raw) };
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Reentering {
        data: Arc<AtomicUsize>,
        runs: Arc<AtomicUsize>,
    }

    impl StreamHandler for Reentering {
        fn process(&mut self, _stream: &StreamRef) {
            if self.runs.fetch_add(1, Ordering::SeqCst) == 0 {
                // SAFETY: the Inner of the callback running now
                unsafe { on_process(self.data.load(Ordering::SeqCst) as *mut c_void) };
            }
        }
    }

    #[test]
    fn a_callback_during_a_callback_does_not_reach_the_handler() {
        let Ok(lib) = ffi::lib() else { return eprintln!("skipped: libpipewire isn't there") };
        let (data, runs) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let handler = Box::new(Reentering { data: data.clone(), runs: runs.clone() });
        // The handler never calls into the stream, so none is made
        let inner = CHeld::new(Inner { stream: StreamRef { lib, raw: std::ptr::null_mut() }, real_time: None, handler: UnsafeCell::new(handler), busy: Cell::new(false) });
        data.store(inner.as_ptr() as usize, Ordering::SeqCst);
        // SAFETY: inner is live for both calls, on this one thread
        unsafe { on_process(inner.as_ptr().cast()) };
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        // And the handler is free again afterwards
        // SAFETY: as above
        unsafe { on_process(inner.as_ptr().cast()) };
        assert_eq!(runs.load(Ordering::SeqCst), 2);
    }
}
