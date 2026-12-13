//! RobotBusBroker C ABI.

use std::os::raw::{c_char, c_int};
use std::path::Path;
use std::ptr;

use robot_bus::broker::{
    RobotBusBroker as RustRobotBusBroker, RobotBusConfig, parse_config::BrokerOptions,
};

use crate::context::{RobotBusContext, context_ref};
use crate::ffi::{anyhow_err, clear_error, cstr_opt, dup_string, err, ok, set_error};

pub(crate) struct RobotBusBroker {
    pub(crate) inner: Option<RustRobotBusBroker>,
}

#[repr(C)]
pub(crate) struct RobotBusBrokerOptions {
    pub message_xsub_bind: *const c_char,
    pub message_xpub_bind: *const c_char,
    pub service_frontend_bind: *const c_char,
    pub service_backend_bind: *const c_char,
    pub action_frontend_bind: *const c_char,
    pub action_backend_bind: *const c_char,
    pub api_listen: *const c_char,
    pub console_listen: *const c_char,
    pub tcp_only: c_int,
    pub no_console: c_int,
    /// Hop-path id for federation (nullable / empty → random UUID at start).
    pub broker_id: *const c_char,
    /// Reserved for ABI compatibility. Set to zero.
    pub reserved_ptr_1: *const *const c_char,
    pub reserved_count_1: usize,
    pub reserved_ptr_2: *const *const c_char,
    pub reserved_count_2: usize,
    pub reserved_ptr_3: *const *const c_char,
    pub reserved_count_3: usize,
    /// Preserve the offsets of the remaining C ABI fields.
    pub reserved: c_int,
    pub domain_id: u32,
    pub advertise_host: *const c_char,
    /// Federation peers as API URLs / `host:port` (GET /api/v1/discover).
    pub peers: *const *const c_char,
    pub peer_count: usize,
    pub reserved_ui: c_int,
    /// When non-zero, hide docs in the console sidebar.
    pub no_docs: c_int,
}

#[unsafe(no_mangle)]
pub extern "C" fn robot_bus_broker_start(
    opts: *const RobotBusBrokerOptions,
) -> *mut RobotBusBroker {
    robot_bus_broker_start_with_context(ptr::null_mut(), opts)
}

fn cstr_array(ptrs: *const *const c_char, count: usize) -> Result<Vec<String>, ()> {
    if count == 0 || ptrs.is_null() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let p = unsafe { *ptrs.add(i) };
        match cstr_opt(p) {
            Some(s) => out.push(s.to_string()),
            None => {
                set_error("null peer string");
                return Err(());
            }
        }
    }
    Ok(out)
}

fn parse_broker_config(opts: *const RobotBusBrokerOptions) -> Result<RobotBusConfig, ()> {
    if opts.is_null() {
        return Ok(RobotBusConfig::default());
    }
    let o = unsafe { &*opts };
    if o.reserved_count_1 != 0 || o.reserved_count_2 != 0 || o.reserved_count_3 != 0 {
        set_error(
            "Per-bus peers were removed. Use peers with broker API addresses (HOST:API_PORT)",
        );
        return Err(());
    }
    // C uses NULL for an unset listener. Keep rejecting an explicit empty
    // address so a caller cannot accidentally bind the default interface.
    let api_listen = cstr_opt(o.api_listen);
    if api_listen == Some("") {
        set_error("invalid api_listen: empty address");
        return Err(());
    }
    BrokerOptions {
        message_xsub_bind: cstr_opt(o.message_xsub_bind).map(str::to_owned),
        message_xpub_bind: cstr_opt(o.message_xpub_bind).map(str::to_owned),
        service_frontend_bind: cstr_opt(o.service_frontend_bind).map(str::to_owned),
        service_backend_bind: cstr_opt(o.service_backend_bind).map(str::to_owned),
        action_frontend_bind: cstr_opt(o.action_frontend_bind).map(str::to_owned),
        action_backend_bind: cstr_opt(o.action_backend_bind).map(str::to_owned),
        api_listen: api_listen.map(str::to_owned),
        console_listen: cstr_opt(o.console_listen).map(str::to_owned),
        tcp_only: o.tcp_only != 0,
        no_console: o.no_console != 0,
        broker_id: cstr_opt(o.broker_id).map(str::to_owned),
        domain_id: o.domain_id,
        advertise_host: cstr_opt(o.advertise_host).map(str::to_owned),
        peers: cstr_array(o.peers, o.peer_count)?,
        no_docs: o.no_docs != 0,
        ..Default::default()
    }
    .into_config()
    .map_err(|e| set_error(e.to_string()))
}

#[unsafe(no_mangle)]
pub extern "C" fn robot_bus_broker_start_with_context(
    ctx: *mut RobotBusContext,
    opts: *const RobotBusBrokerOptions,
) -> *mut RobotBusBroker {
    robot_bus_broker_start_with_context_in(ctx, opts, ptr::null())
}

#[unsafe(no_mangle)]
pub extern "C" fn robot_bus_broker_start_with_context_in(
    ctx: *mut RobotBusContext,
    opts: *const RobotBusBrokerOptions,
    ipc_root: *const c_char,
) -> *mut RobotBusBroker {
    clear_error();
    let config = match parse_broker_config(opts) {
        Ok(c) => c,
        Err(()) => return ptr::null_mut(),
    };
    let owned;
    let context = if ctx.is_null() {
        owned = robot_bus::Context::new();
        &owned
    } else {
        match context_ref(ctx) {
            Ok(c) => c,
            Err(_) => return ptr::null_mut(),
        }
    };
    let ipc_root = cstr_opt(ipc_root).map(Path::new);
    match RustRobotBusBroker::start_with_context_in(context, config, ipc_root) {
        Ok(inner) => Box::into_raw(Box::new(RobotBusBroker { inner: Some(inner) })),
        Err(e) => {
            set_error(e.to_string());
            ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn robot_bus_broker_free(b: *mut RobotBusBroker) {
    if b.is_null() {
        return;
    }
    unsafe {
        let mut broker = Box::from_raw(b);
        if let Some(inner) = broker.inner.take() {
            let _ = inner.stop();
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn robot_bus_broker_stop(b: *mut RobotBusBroker) -> c_int {
    if b.is_null() {
        return err("null broker");
    }
    let broker = unsafe { &mut *b };
    if let Some(inner) = broker.inner.take() {
        match inner.stop() {
            Ok(()) => ok(),
            Err(e) => anyhow_err(e),
        }
    } else {
        ok()
    }
}

fn broker_ref(b: *const RobotBusBroker) -> Result<&'static RustRobotBusBroker, c_int> {
    if b.is_null() {
        return Err(err("null broker"));
    }
    match unsafe { &*b }.inner.as_ref() {
        Some(inner) => Ok(unsafe {
            // Lifetime is tied to the broker handle; caller must keep it alive.
            &*(inner as *const RustRobotBusBroker)
        }),
        None => Err(err("broker already stopped")),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn robot_bus_broker_message_xsub_bind(b: *const RobotBusBroker) -> *mut c_char {
    match broker_ref(b) {
        Ok(inner) => {
            clear_error();
            dup_string(&inner.message.xsub_bind)
        }
        Err(_) => ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn robot_bus_broker_message_xpub_bind(b: *const RobotBusBroker) -> *mut c_char {
    match broker_ref(b) {
        Ok(inner) => {
            clear_error();
            dup_string(&inner.message.xpub_bind)
        }
        Err(_) => ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn robot_bus_broker_service_frontend_bind(b: *const RobotBusBroker) -> *mut c_char {
    match broker_ref(b) {
        Ok(inner) => {
            clear_error();
            dup_string(&inner.service.frontend_bind)
        }
        Err(_) => ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn robot_bus_broker_service_backend_bind(b: *const RobotBusBroker) -> *mut c_char {
    match broker_ref(b) {
        Ok(inner) => {
            clear_error();
            dup_string(&inner.service.backend_bind)
        }
        Err(_) => ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn robot_bus_broker_action_frontend_bind(b: *const RobotBusBroker) -> *mut c_char {
    match broker_ref(b) {
        Ok(inner) => {
            clear_error();
            dup_string(&inner.action.frontend_bind)
        }
        Err(_) => ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn robot_bus_broker_action_backend_bind(b: *const RobotBusBroker) -> *mut c_char {
    match broker_ref(b) {
        Ok(inner) => {
            clear_error();
            dup_string(&inner.action.backend_bind)
        }
        Err(_) => ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn robot_bus_broker_api_listen(b: *const RobotBusBroker) -> *mut c_char {
    match broker_ref(b) {
        Ok(inner) => {
            clear_error();
            dup_string(&inner.api_listen().to_string())
        }
        Err(_) => ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn robot_bus_broker_console_listen(b: *const RobotBusBroker) -> *mut c_char {
    match broker_ref(b) {
        Ok(inner) => {
            clear_error();
            match inner.console_listen() {
                Some(addr) => dup_string(&addr.to_string()),
                None => ptr::null_mut(),
            }
        }
        Err(_) => ptr::null_mut(),
    }
}
