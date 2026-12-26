//! One connection to a PipeWire daemon with its own loop thread, shared by everything that talks to PipeWire, and the
//! registry listing the nodes it can see.

use super::ffi::{self, CHeld, CoreEvents, Lib, NodeEvents, RegistryEvents, SpaDict, SpaHook};
use super::pod::{ObjectPod, Scalar, FORMAT_VIDEO_SIZE, PARAM_ENUM_FORMAT, PARAM_FORMAT};
use super::video;
use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::Duration;

/// How long a connection waits for the daemon's first answer.
const HELLO_TIMEOUT: Duration = Duration::from_secs(3);

/// A node as the registry lists it, with the properties it was announced with and, once it has said them, all of its own.
#[derive(Clone, Debug, Default)]
pub struct Node {
    pub id: u32,
    /// The daemon's serial for it (object.serial), 0 when it didn't say.
    pub serial: u64,
    pub props: Vec<(String, String)>,
    /// The picture size a video node offers, once it has said (a node that offers a range gets its default).
    pub video_size: Option<(u32, u32)>,
    /// Whether a VideoConsumer can read one of the formats a video node offers, None until it has said any.
    pub readable: Option<bool>,
    /// What the program behind it calls itself (application.name), "" when it doesn't say.
    pub owner: String,
}

impl Node {
    pub fn prop(&self, key: &str) -> Option<&str> {
        self.props.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    pub fn name(&self) -> &str {
        self.prop("node.name").unwrap_or("")
    }

    pub fn media_class(&self) -> &str {
        self.prop("media.class").unwrap_or("")
    }
}

/// A bound node, destroyed on drop: only ever dropped on the loop thread or after it has stopped.
struct NodeProxy {
    lib: &'static Lib,
    proxy: *mut c_void,
    hook: CHeld<SpaHook>,
    context: CHeld<NodeContext>,
}

// SAFETY: only touched on the loop thread, or after it has stopped
unsafe impl Send for NodeProxy {}

impl Drop for NodeProxy {
    fn drop(&mut self) {
        // SAFETY: the proxy was bound and is destroyed once, its listener taken off first so nothing reaches the hook and context freed after
        unsafe {
            ffi::hook_remove(self.hook.as_ptr());
            (self.lib.proxy_destroy)(self.proxy);
        }
    }
}

struct State {
    nodes: BTreeMap<u32, Node>,
    proxies: BTreeMap<u32, NodeProxy>,
    /// What each program connected to the daemon calls itself, by its id.
    clients: BTreeMap<u32, String>,
    synced: bool,
}

impl State {
    /// A listed node with its owner's name, which can have arrived after it.
    fn owned(&self, node: &Node) -> Node {
        let client = node.prop("client.id").and_then(|id| id.parse().ok()).and_then(|id: u32| self.clients.get(&id));
        Node { owner: client.cloned().unwrap_or_default(), ..node.clone() }
    }

    fn listed(&self) -> Vec<Node> {
        self.nodes.values().map(|node| self.owned(node)).collect()
    }
}

/// What the loop thread's callbacks reach.
struct Shared {
    lib: &'static Lib,
    state: Mutex<State>,
    changed: Condvar,
    dead: AtomicBool,
    registry: AtomicUsize,
}

impl Shared {
    /// The listing, still usable after a caller's code panicked while it was held.
    fn state(&self) -> MutexGuard<'_, State> {
        // The poison goes too, or every later wait on the condvar would come back at once
        self.state.lock().unwrap_or_else(|e| {
            self.state.clear_poison();
            e.into_inner()
        })
    }
}

struct NodeContext {
    shared: *const Shared,
    id: u32,
}

/// A connection to PipeWire: the default daemon, or the remote a file descriptor leads to.
pub struct Connection {
    lib: &'static Lib,
    thread_loop: *mut c_void,
    context: *mut c_void,
    core: *mut c_void,
    registry: *mut c_void,
    shared: CHeld<Shared>,
    core_hook: CHeld<SpaHook>,
    registry_hook: CHeld<SpaHook>,
}

// SAFETY: the raw pointers belong to libpipewire objects that are only used with the loop locked
unsafe impl Send for Connection {}
// SAFETY: as above, and the rest is behind mutexes
unsafe impl Sync for Connection {}

static CORE_EVENTS: CoreEvents = CoreEvents { version: 0, info: std::ptr::null(), done: Some(on_core_done), ping: std::ptr::null(), error: Some(on_core_error), remove_id: std::ptr::null(), bound_id: std::ptr::null(), add_mem: std::ptr::null(), remove_mem: std::ptr::null(), bound_props: std::ptr::null() };
static REGISTRY_EVENTS: RegistryEvents = RegistryEvents { version: 0, global: Some(on_global), global_remove: Some(on_global_remove) };
static NODE_EVENTS: NodeEvents = NodeEvents { version: 0, info: Some(on_node_info), param: Some(on_node_param) };

/// Runs a callback body without letting a panic unwind into C.
fn guarded(body: impl FnOnce()) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body));
}

unsafe extern "C" fn on_core_done(data: *mut c_void, id: u32, _seq: c_int) {
    guarded(|| {
        if id != 0 {
            return;
        }
        // SAFETY: data is the Shared the listener was added with, which outlives the loop thread
        let shared = unsafe { &*(data as *const Shared) };
        shared.state().synced = true;
        shared.changed.notify_all();
    });
}

unsafe extern "C" fn on_core_error(data: *mut c_void, id: u32, _seq: c_int, res: c_int, _message: *const c_char) {
    guarded(|| {
        // An error on the core itself (id 0) with a broken pipe is the daemon going away
        if id == 0 && (res == -libc::EPIPE || res == -libc::ECONNRESET) {
            // SAFETY: as on_core_done
            let shared = unsafe { &*(data as *const Shared) };
            shared.dead.store(true, Ordering::SeqCst);
            shared.changed.notify_all();
        }
    });
}

unsafe extern "C" fn on_global(data: *mut c_void, id: u32, _permissions: u32, kind: *const c_char, _version: u32, props: *const SpaDict) {
    guarded(|| {
        if kind.is_null() {
            return;
        }
        // SAFETY: kind is a NUL-terminated string
        let kind = unsafe { CStr::from_ptr(kind) }.to_bytes();
        let client = kind == ffi::PW_TYPE_CLIENT.as_bytes();
        if !client && kind != ffi::PW_TYPE_NODE.as_bytes() {
            return;
        }
        // SAFETY: as on_core_done
        let shared = unsafe { &*(data as *const Shared) };
        // SAFETY: props is valid for this call
        let props = unsafe { ffi::dict_pairs(props) };
        if client {
            if let Some((_, name)) = props.into_iter().find(|(k, _)| k == "application.name") {
                shared.state().clients.insert(id, name);
            }
            return;
        }
        let serial = props.iter().find(|(k, _)| k == "object.serial").and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
        let video = props.iter().any(|(k, v)| k == "media.class" && v.contains("Video"));
        let node = Node { id, serial, props, ..Node::default() };
        shared.state().nodes.insert(id, node);
        shared.changed.notify_all();
        if !video {
            return;
        }
        // The listing is unlocked while binding, so nothing that answers right away can wait on it
        let registry = shared.registry.load(Ordering::SeqCst) as *mut c_void;
        // SAFETY: the registry is live while its events arrive
        let proxy = unsafe { ffi::registry_bind_node(registry, id) };
        if proxy.is_null() {
            return;
        }
        let held = NodeProxy { lib: shared.lib, proxy, hook: CHeld::new(SpaHook::new()), context: CHeld::new(NodeContext { shared, id }) };
        let (hook, context) = (held.hook.as_ptr(), held.context.as_ptr().cast::<c_void>());
        // Stored before it listens, so the listener never outlives what it points at; an older proxy under this id is destroyed
        drop(shared.state().proxies.insert(id, held));
        // SAFETY: the proxy is live, and its hook and context stay in the proxies map until NodeProxy's drop takes the listener off
        unsafe { ffi::node_listen(proxy, hook, &NODE_EVENTS, context, vec![PARAM_ENUM_FORMAT, PARAM_FORMAT]) };
    });
}

unsafe extern "C" fn on_global_remove(data: *mut c_void, id: u32) {
    guarded(|| {
        // SAFETY: as on_core_done
        let shared = unsafe { &*(data as *const Shared) };
        let mut state = shared.state();
        state.nodes.remove(&id);
        state.clients.remove(&id);
        drop(state.proxies.remove(&id));
        shared.changed.notify_all();
    });
}

/// Everything a video node says about itself, of which the registry only passes a few properties on.
unsafe extern "C" fn on_node_info(data: *mut c_void, info: *const ffi::NodeInfo) {
    guarded(|| {
        // SAFETY: info is null or valid for this call
        let Some(info) = (unsafe { info.as_ref() }) else { return };
        // SAFETY: the properties are null or valid for this call
        let said = unsafe { ffi::dict_pairs(info.props) };
        // SAFETY: as on_node_param
        let context = unsafe { &*(data as *const NodeContext) };
        // SAFETY: the Shared outlives the loop thread
        let shared = unsafe { &*context.shared };
        let mut state = shared.state();
        let Some(node) = state.nodes.get_mut(&context.id) else { return };
        for (key, value) in said {
            match node.props.iter_mut().find(|(k, _)| *k == key) {
                Some(known) => known.1 = value,
                None => node.props.push((key, value)),
            }
        }
        drop(state);
        shared.changed.notify_all();
    });
}

unsafe extern "C" fn on_node_param(data: *mut c_void, _seq: c_int, id: u32, index: u32, _next: u32, param: *const u8) {
    guarded(|| {
        if id != PARAM_ENUM_FORMAT && id != PARAM_FORMAT {
            return;
        }
        // SAFETY: data is the NodeContext the listener was added with, kept alive until the proxy is destroyed
        let context = unsafe { &*(data as *const NodeContext) };
        // SAFETY: param is valid for this call
        let Some(pod) = (unsafe { ObjectPod::from_ptr(param) }) else { return };
        // SAFETY: the Shared outlives the loop thread
        let shared = unsafe { &*context.shared };
        let mut state = shared.state();
        if let Some(node) = state.nodes.get_mut(&context.id) {
            if let Some(Scalar::Rect(width, height)) = pod.prop(FORMAT_VIDEO_SIZE).and_then(|p| p.value.default_value()) {
                node.video_size = Some((width, height));
            }
            if id == PARAM_ENUM_FORMAT {
                // The list starts over at 0 when it changes
                let before = index > 0 && node.readable == Some(true);
                node.readable = Some(before || video::reads(&pod));
            }
        }
        shared.changed.notify_all();
    });
}

impl Connection {
    /// The connection everything shares, made on first use and let go of when nobody holds it.
    pub fn shared() -> Result<Arc<Connection>, String> {
        static SHARED: Mutex<Weak<Connection>> = Mutex::new(Weak::new());
        let mut slot = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(connection) = slot.upgrade().filter(|c| !c.is_dead()) {
            return Ok(connection);
        }
        let connection = Connection::connect()?;
        *slot = Arc::downgrade(&connection);
        Ok(connection)
    }

    /// A connection of its own to the default daemon (PIPEWIRE_REMOTE or pipewire-0).
    pub fn connect() -> Result<Arc<Connection>, String> {
        Connection::connect_to(&[])
    }

    /// A connection to the daemon with this socket.
    #[cfg(test)]
    pub(crate) fn connect_at(socket: &std::path::Path) -> Result<Arc<Connection>, String> {
        Connection::connect_to(&[("remote.name", &socket.to_string_lossy())])
    }

    /// A connection to the daemon these properties name.
    fn connect_to(remote: &[(&str, &str)]) -> Result<Arc<Connection>, String> {
        /// The loop and context of the last try that found no daemon: some of PipeWire's modules leave memory behind with every context.
        static SPARE: Mutex<Option<(usize, usize)>> = Mutex::new(None);
        let lib = ffi::lib()?;
        let spare = SPARE.lock().unwrap_or_else(|e| e.into_inner()).take();
        // SAFETY: the loop is made, started and used through libpipewire's own calls, in the order its documentation gives; a spare one was never started
        unsafe {
            let (thread_loop, context) = match spare {
                Some((thread_loop, context)) => (thread_loop as *mut c_void, context as *mut c_void),
                None => {
                    let thread_loop = (lib.thread_loop_new)(c"telescope-pipewire".as_ptr(), std::ptr::null());
                    if thread_loop.is_null() {
                        return Err("PipeWire's loop couldn't be made".into());
                    }
                    let context = (lib.context_new)((lib.thread_loop_get_loop)(thread_loop), std::ptr::null_mut(), 0);
                    if context.is_null() {
                        (lib.thread_loop_destroy)(thread_loop);
                        return Err("PipeWire isn't running".into());
                    }
                    (thread_loop, context)
                }
            };
            (lib.thread_loop_lock)(thread_loop);
            let core = (lib.context_connect)(context, if remote.is_empty() { std::ptr::null_mut() } else { ffi::properties(lib, remote) }, 0);
            if core.is_null() {
                (lib.thread_loop_unlock)(thread_loop);
                let before = SPARE.lock().unwrap_or_else(|e| e.into_inner()).replace((thread_loop as usize, context as usize));
                if let Some((thread_loop, context)) = before {
                    (lib.context_destroy)(context as *mut c_void);
                    (lib.thread_loop_destroy)(thread_loop as *mut c_void);
                }
                return Err("PipeWire isn't running".into());
            }
            let registry = ffi::core_get_registry(core);
            let shared = CHeld::new(Shared { lib, state: Mutex::new(State { nodes: BTreeMap::new(), proxies: BTreeMap::new(), clients: BTreeMap::new(), synced: false }), changed: Condvar::new(), dead: AtomicBool::new(false), registry: AtomicUsize::new(registry as usize) });
            let core_hook = CHeld::new(SpaHook::new());
            let registry_hook = CHeld::new(SpaHook::new());
            let data = shared.as_ptr().cast::<c_void>();
            ffi::core_add_listener(core, core_hook.as_ptr(), &CORE_EVENTS, data);
            if !registry.is_null() {
                ffi::registry_add_listener(registry, registry_hook.as_ptr(), &REGISTRY_EVENTS, data);
            }
            ffi::core_sync(core, 1);
            (lib.thread_loop_start)(thread_loop);
            (lib.thread_loop_unlock)(thread_loop);
            let connection = Arc::new(Connection { lib, thread_loop, context, core, registry, shared, core_hook, registry_hook });
            // The first answer carries every node that was there already
            let (state, _) = connection.listing().changed.wait_timeout_while(connection.listing().state(), HELLO_TIMEOUT, |s| !s.synced && !connection.is_dead()).unwrap_or_else(|e| e.into_inner());
            let ready = state.synced;
            drop(state);
            if !ready {
                return Err("PipeWire didn't answer".into());
            }
            Ok(connection)
        }
    }

    fn listing(&self) -> &Shared {
        // SAFETY: Shared lives until the connection is dropped, and everything that reaches it takes it by shared reference
        unsafe { &*self.shared.as_ptr() }
    }

    /// Whether the daemon has gone away.
    pub fn is_dead(&self) -> bool {
        self.listing().dead.load(Ordering::SeqCst)
    }

    /// Every node the daemon lists now.
    pub fn nodes(&self) -> Vec<Node> {
        self.listing().state().listed()
    }

    /// One node, if it's still there.
    pub fn node(&self, id: u32) -> Option<Node> {
        let state = self.listing().state();
        state.nodes.get(&id).map(|node| state.owned(node))
    }

    /// Runs `body` with the loop locked, which is what any call into a PipeWire object from another thread needs.
    pub(super) fn locked<R>(&self, body: impl FnOnce() -> R) -> R {
        // SAFETY: the thread loop lives as long as the connection
        unsafe { (self.lib.thread_loop_lock)(self.thread_loop) };
        let result = body();
        // SAFETY: as above, and locked just now
        unsafe { (self.lib.thread_loop_unlock)(self.thread_loop) };
        result
    }

    /// Waits until the loop thread has run what other threads queued to it so far, with the loop unlocked.
    pub(super) fn drain_queue(&self) {
        // SAFETY: the thread loop lives as long as the connection, and the caller doesn't hold its lock
        unsafe { ffi::loop_drain((self.lib.thread_loop_get_loop)(self.thread_loop)) };
    }

    pub(super) fn lib(&self) -> &'static Lib {
        self.lib
    }

    pub(super) fn core(&self) -> *mut c_void {
        self.core
    }

    /// Waits up to `timeout` until `ready` says so for the nodes listed now (a changed listing wakes it).
    pub fn wait_for_nodes(&self, timeout: Duration, ready: impl Fn(&[Node]) -> bool) -> bool {
        let shared = self.listing();
        let (state, _) = shared.changed.wait_timeout_while(shared.state(), timeout, |s| {
            let nodes = s.listed();
            !ready(&nodes) && !self.is_dead()
        }).unwrap_or_else(|e| e.into_inner());
        let nodes = state.listed();
        drop(state);
        ready(&nodes)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let lib = self.lib;
        // SAFETY: the loop is stopped before anything it uses goes, and every object is destroyed once, in the reverse order it was made
        unsafe {
            (lib.thread_loop_stop)(self.thread_loop);
            let proxies = std::mem::take(&mut self.listing().state().proxies);
            drop(proxies);
            // Both listeners come off while their objects are still there; the hooks and Shared are freed with the connection's fields
            ffi::hook_remove(self.registry_hook.as_ptr());
            if !self.registry.is_null() {
                (lib.proxy_destroy)(self.registry);
            }
            ffi::hook_remove(self.core_hook.as_ptr());
            (lib.core_disconnect)(self.core);
            (lib.context_destroy)(self.context);
            (lib.thread_loop_destroy)(self.thread_loop);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_source::{FakeSource, Memory, SourceSpec};
    use super::super::VideoFormat;
    use super::*;

    #[cfg(target_env = "gnu")]
    #[test]
    fn looking_for_a_daemon_that_isnt_there_leaves_nothing_behind() {
        let runs = Connection::connect().is_ok();
        let look = || Connection::connect_to(&[("remote.name", "telescope-no-such-daemon")]).err();
        if look().as_deref() != Some("PipeWire isn't running") {
            return eprintln!("skipped: PipeWire's library isn't there");
        }
        // SAFETY: only reads the allocator's own numbers
        let held = || unsafe { libc::mallinfo2() }.uordblks;
        // The least of three rounds, as another test can allocate meanwhile
        let grown = (0..3).map(|_| { let before = held(); (0..100).for_each(|_| assert!(look().is_some())); held().saturating_sub(before) }).min().unwrap();
        assert!(grown < 10_000, "100 tries left {grown} bytes behind");
        assert_eq!(Connection::connect().is_ok(), runs, "one that starts later is found");
    }

    #[test]
    fn a_panicking_wait_leaves_the_connection_listing_new_nodes() {
        let Ok(connection) = Connection::connect() else { return eprintln!("skipped: PipeWire isn't there") };
        let waited = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| connection.wait_for_nodes(Duration::from_secs(1), |_| panic!("the caller's check broke"))));
        assert!(waited.is_err());
        // A video node appearing afterwards is bound, listened to and listed
        let name = format!("telescope-poison-test-{}", std::process::id());
        let props = vec![("media.class".to_string(), "Video/Source".to_string()), ("node.name".to_string(), name.clone())];
        let _source = FakeSource::start(&connection, SourceSpec { name: name.clone(), props, width: 64, height: 32, format: VideoFormat::Bgra, memory: Memory::MemFd }).unwrap();
        assert!(connection.wait_for_nodes(Duration::from_secs(5), |nodes| nodes.iter().any(|n| n.name() == name && n.video_size == Some((64, 32)))));
    }
}
