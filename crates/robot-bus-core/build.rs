use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    // libzmq uses Advapi32 security APIs on Windows. Recent Rust toolchains no
    // longer link advapi32 via std, so dependents fail to link
    // InitializeSecurityDescriptor / SetSecurityDescriptorDacl unless this
    // crate emits the link directive (it propagates to bins and cdylibs).
    let target = env::var("TARGET").unwrap_or_default();
    if target.contains("windows") {
        println!("cargo:rustc-link-lib=advapi32");
    }

    // Must run before libzmq is compiled: `zeromq_src` builds the bundled
    // 4.3.5 sources from the crates.io checkout.
    patch_libzmq_torn_multipart();
    zeromq_src::Build::new().build();
}

/// Stock libzmq aborts the process when a peer disconnects after the first
/// frame of a multipart message has already been read (`fq.cpp`:
/// `zmq_assert (!_more)`). Federation stops brokers while calls are in flight,
/// which is that situation, and the assert took down the whole test process.
///
/// The patched `fq` reports the tear once as `ECONNRESET` and leaves the socket
/// ready for the next complete message. No field is added, so `fq_t` keeps the
/// layout the other objects in this build were compiled against.
fn patch_libzmq_torn_multipart() {
    const MARKER: &str = "ROBOT_BUS_TORN_MULTIPART";
    let path = libzmq_fq_cpp();
    let source =
        fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    if source.contains(MARKER) {
        return;
    }

    let patched = replace_once(
        &source,
        "    const pipes_t::size_type index = _pipes.index (pipe_);\n\n    //  Remove the pipe from the list; adjust number of active pipes\n",
        "    const pipes_t::size_type index = _pipes.index (pipe_);\n\n    //  ROBOT_BUS_TORN_MULTIPART: this pipe still owed us frames.\n    const bool torn = _more && index == _current;\n\n    //  Remove the pipe from the list; adjust number of active pipes\n",
    );
    let patched = replace_once(
        &patched,
        "    _pipes.erase (pipe_);\n}\n",
        "    _pipes.erase (pipe_);\n\n    //  ROBOT_BUS_TORN_MULTIPART: remember the tear in _current. It is only\n    //  ever an index into _pipes, so this value is otherwise unused.\n    if (torn) {\n        _more = false;\n        _current = static_cast<pipes_t::size_type> (-1);\n    }\n}\n",
    );
    let patched = replace_once(
        &patched,
        "    int rc = msg_->close ();\n    errno_assert (rc == 0);\n\n    //  Round-robin over the pipes to get the next message.\n",
        "    int rc = msg_->close ();\n    errno_assert (rc == 0);\n\n    //  ROBOT_BUS_TORN_MULTIPART: report the disconnect once. The next\n    //  receive starts a new message instead of appending to this one.\n    if (_current == static_cast<pipes_t::size_type> (-1)) {\n        _current = 0;\n        _more = false;\n        rc = msg_->init ();\n        errno_assert (rc == 0);\n        errno = ECONNRESET;\n        return -1;\n    }\n\n    //  Round-robin over the pipes to get the next message.\n",
    );
    let patched = replace_once(
        &patched,
        "        //  Check the atomicity of the message.\n        //  If we've already received the first part of the message\n        //  we should get the remaining parts without blocking.\n        zmq_assert (!_more);\n",
        "        //  ROBOT_BUS_TORN_MULTIPART: the rest of this message will not arrive\n        //  (the peer disconnected, or rolled the frames back). Stock libzmq\n        //  aborts here. Drop the remainder instead.\n        if (_more) {\n            _more = false;\n            rc = msg_->init ();\n            errno_assert (rc == 0);\n            errno = ECONNRESET;\n            return -1;\n        }\n",
    );
    let patched = replace_once(
        &patched,
        "bool zmq::fq_t::has_in ()\n{\n    //  There are subsequent parts of the partly-read message available.\n    if (_more)\n        return true;\n",
        "bool zmq::fq_t::has_in ()\n{\n    //  ROBOT_BUS_TORN_MULTIPART: a recv must run to report the tear.\n    if (_current == static_cast<pipes_t::size_type> (-1))\n        return true;\n\n    //  There are subsequent parts of the partly-read message available.\n    if (_more)\n        return true;\n",
    );

    if !patched.contains(MARKER) {
        panic!(
            "libzmq {} no longer matches the torn-multipart patch; update build.rs",
            path.display()
        );
    }
    fs::write(&path, patched).unwrap_or_else(|err| panic!("write {}: {err}", path.display()));
}

fn replace_once(source: &str, from: &str, to: &str) -> String {
    let Some(at) = source.find(from) else {
        panic!("torn-multipart patch could not find:\n{from}");
    };
    let mut out = String::with_capacity(source.len() + to.len());
    out.push_str(&source[..at]);
    out.push_str(to);
    out.push_str(&source[at + from.len()..]);
    out
}

fn libzmq_fq_cpp() -> PathBuf {
    let cargo_home = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env::var("HOME").expect("HOME")).join(".cargo"));
    let registry = cargo_home.join("registry").join("src");
    let mut found = Vec::new();
    if let Ok(indexes) = fs::read_dir(&registry) {
        for index in indexes.flatten() {
            let candidate = index
                .path()
                .join("zeromq-src-0.3.6+4.3.5")
                .join("vendor")
                .join("src")
                .join("fq.cpp");
            if candidate.is_file() {
                found.push(candidate);
            }
        }
    }
    if found.len() == 1 {
        return found.remove(0);
    }
    panic!(
        "expected one zeromq-src 0.3.6 fq.cpp under {}, found {}",
        registry.display(),
        found.len()
    );
}
