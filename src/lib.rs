//! `rustos-coreutils` — `ls`, `cat`, `uname`, `clear` (Batch 14),
//! `write` (Batch 15), and `ping` (Phase 7 of the RISC-V port)
//! for the RustOS shell.
//!
//! A `no_std` LIBRARY crate, not standalone programs — and that is
//! deliberate, not a shortcut:
//!
//! * `spawn` ignores `argv` in v1, so a standalone `cat /path`
//!   could never receive its path; and the shell has no
//!   external-command support and no `wait`, so it could never run
//!   one and reap it. Standalone coreutils binaries come when
//!   `argv` lands — until then these are library functions the
//!   shell calls as builtins (see `rustos-sh`).
//! * A library keeps one `RustosAlloc` per program binary: the
//!   shell owns libc's `ALLOCATOR`, and this crate allocates
//!   through it (see `rustos-libc/src/heap.rs`).
//!
//! The commands work over [`rustos_libc::Syscalls`], so host tests
//! drive them through [`rustos_libc::MockBackend`] with no real
//! syscall: `ls` lists a directory fd one line per `read`,
//! `cat` streams a file fd in chunks. Path resolution and
//! normalisation live in the kernel's `open` (see
//! `rustos-kernel/src/fs.rs`); this crate only formats and
//! streams.
//!
//! ## Behaviour
//!
//! * `ls [path]` (default `"/"`): opens the path with
//!   `O_DIRECTORY` and prints the entries sorted, one per line.
//!   `-ENOENT` prints `ls: <path>: No such file or directory`;
//!   `-ENOTDIR` (a file) prints just the file's basename, Unix
//!   style. Directory entries arrive from the kernel one line per
//!   `read` (`"name\n"` / `"name/\n"`); the sort here is what makes
//!   the output deterministic — the kernel yields creation order.
//! * `cat <path>`: streams the file to stdout verbatim (no added
//!   newline — a file without a trailing newline prints without
//!   one, like Unix `cat`). `-ENOENT` and `-EISDIR` print the
//!   matching `cat: <path>: ...` line; no argument prints the
//!   usage line.
//! * `uname`: prints the static `"RustOS 0.1.0 x86_64 rustos"`
//!   (a build-time constant — no syscall).
//! * `clear`: writes `"\x1b[2J\x1b[H"`. The framebuffer console
//!   honours `2J` (erase display, see `rustos-tty`'s
//!   `clear_screen_empties_and_homes`); a serial terminal honours
//!   it too. The VGA text console does not interpret escapes — it
//!   draws them as blocks, a pre-existing VGA limitation, not
//!   something `clear` can work around.
//! * `write <path> <text>` (Batch 15): creates or truncates the
//!   file and writes `<text>` plus a newline. The kernel opens
//!   with `O_WRONLY | O_CREAT | O_TRUNC`; parents are created by
//!   the kernel's `resolve_parent`, so `write /a/b/c.txt ...`
//!   works even when `/a/b` does not exist yet. `-EBADF` means
//!   the disk fs is not mounted (the read-only ramdisk is the
//!   root fs), so the message says so instead of the bare errno;
//!   `-ENOSPC` means the 8 MiB disk partition is full. A short
//!   write (kernel wrote fewer bytes than asked) is an error
//!   line, not silent success.
//! * `ping [ip]` (Phase 7): one ICMP echo request to `ip` (a
//!   dotted-quad, default `10.0.2.2` — the QEMU gateway) and
//!   print the round-trip time. Under the default QEMU user
//!   networking only the gateway answers ICMP, so a ping to
//!   anything else reports "host unreachable" (no ARP reply)
//!   or "timed out" (no echo reply) — that is the network, not
//!   the kernel (see `rustos-kernel`'s net module docs). A bad
//!   address prints the usage line.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use rustos_libc::{
    uprintln, Error, Syscalls, FD_STDOUT, O_CREAT, O_DIRECTORY, O_RDONLY, O_TRUNC, O_WRONLY,
};

/// The system version `uname` reports (matches the seed
/// `/README.txt` and the host shell demo's `VERSION`).
pub const VERSION: &str = "RustOS 0.1.0";

/// The whole `uname` line, minus the newline.
pub const UNAME_STRING: &str = "RustOS 0.1.0 x86_64 rustos";

/// `ls [path]`: list a directory, entries sorted, one per line.
/// `path` is `None` for the default (`"/"`).
pub fn ls(sys: &mut Syscalls, path: Option<&str>) {
    let path = path.unwrap_or("/");
    match sys.open(path, O_DIRECTORY) {
        Ok(fd) => {
            let mut names: Vec<String> = Vec::new();
            let mut buf = [0u8; 64];
            loop {
                match sys.read(fd, &mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let line = core::str::from_utf8(&buf[..n]).unwrap_or("");
                        names.push(line.trim_end_matches('\n').to_string());
                    }
                    Err(_) => break,
                }
            }
            let _ = sys.close(fd);
            names.sort();
            for name in names {
                uprintln!(sys, "{}", name);
            }
        }
        Err(Error::NOENT) => uprintln!(sys, "ls: {}: No such file or directory", path),
        Err(Error::NOTDIR) => uprintln!(sys, "{}", basename(path)),
        Err(e) => uprintln!(sys, "ls: {}: {}", path, e),
    }
}

/// `cat <path>`: stream a file to stdout verbatim. `path` is
/// `None` when the shell got no argument.
pub fn cat(sys: &mut Syscalls, path: Option<&str>) {
    let Some(path) = path else {
        uprintln!(sys, "usage: cat <path>");
        return;
    };
    match sys.open(path, O_RDONLY) {
        Ok(fd) => {
            let mut buf = [0u8; 256];
            loop {
                match sys.read(fd, &mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let _ = sys.write(FD_STDOUT, &buf[..n]);
                    }
                    Err(_) => break,
                }
            }
            let _ = sys.close(fd);
        }
        Err(Error::NOENT) => uprintln!(sys, "cat: {}: No such file or directory", path),
        Err(Error::ISDIR) => uprintln!(sys, "cat: {}: Is a directory", path),
        Err(e) => uprintln!(sys, "cat: {}: {}", path, e),
    }
}

/// `uname`: print the static system line.
pub fn uname(sys: &mut Syscalls) {
    uprintln!(sys, "{}", UNAME_STRING);
}

/// `write <path> <text>`: create or truncate the file and write
/// `<text>` plus a trailing newline (Batch 15). `path` is `None`
/// when the shell got no argument, `text` is empty when it got
/// no text after the path — both print the usage line.
pub fn write(sys: &mut Syscalls, path: Option<&str>, text: &str) {
    let Some(path) = path else {
        uprintln!(sys, "usage: write <path> <text>");
        return;
    };
    if text.is_empty() {
        uprintln!(sys, "usage: write <path> <text>");
        return;
    }
    match sys.open(path, O_WRONLY | O_CREAT | O_TRUNC) {
        Ok(fd) => {
            let mut data = Vec::with_capacity(text.len() + 1);
            data.extend_from_slice(text.as_bytes());
            data.push(b'\n');
            let result = sys.write(fd, &data);
            let _ = sys.close(fd);
            match result {
                Ok(n) if n == data.len() => {}
                Ok(n) => uprintln!(
                    sys,
                    "write: {}: short write ({} of {} bytes)",
                    path,
                    n,
                    data.len()
                ),
                Err(Error::NOSPC) => {
                    uprintln!(sys, "write: {}: No space left on device", path)
                }
                Err(e) => uprintln!(sys, "write: {}: {}", path, e),
            }
        }
        // Writes only exist on the disk fs: the ramdisk root fs
        // answers -EBADF, and the bare errno would say nothing
        // useful on the shell's line.
        Err(Error::BADF) => uprintln!(
            sys,
            "write: {}: read-only filesystem (disk partition not mounted)",
            path
        ),
        Err(Error::NOSPC) => uprintln!(sys, "write: {}: No space left on device", path),
        Err(e) => uprintln!(sys, "write: {}: {}", path, e),
    }
}

/// `clear`: erase the display and home the cursor.
pub fn clear(sys: &mut Syscalls) {
    let _ = sys.write(FD_STDOUT, b"\x1b[2J\x1b[H");
}

/// Parse a dotted-quad IPv4 address: four decimal octets
/// (0–255), exactly three dots, nothing else. Returns the
/// octets, or `None` for anything else. Pure — host-tested.
/// (The same shape as `rustos-net`'s `Ipv4Addr::parse`, kept
/// here so the shell's builtin does not depend on the net
/// crate — the shell is `no_std` and `rustos-net` is not one
/// of its deps.)
pub fn parse_ipv4(s: &str) -> Option<[u8; 4]> {
    let mut out = [0u8; 4];
    let mut parts = s.split('.');
    for slot in out.iter_mut() {
        let p = parts.next()?;
        if p.is_empty() || p.len() > 3 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *slot = p.parse().ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    Some(out)
}

/// `ping [ip]` (Phase 7): one ICMP echo request to `ip` (a
/// dotted-quad, default `10.0.2.2` — the QEMU gateway) and
/// print the round-trip time. `target` is `None` when the
/// shell got no argument. Under the default QEMU user
/// networking only the gateway answers ICMP — a ping to
/// anything else reports "host unreachable" (no ARP reply) or
/// "timed out" (no echo reply), and that is the network, not
/// the kernel.
pub fn ping(sys: &mut Syscalls, target: Option<&str>) {
    let target = target.unwrap_or("10.0.2.2");
    let Some(octets) = parse_ipv4(target) else {
        uprintln!(sys, "usage: ping [ip] (e.g. ping 10.0.2.2)");
        return;
    };
    match sys.ping(octets) {
        Ok(ms) => uprintln!(sys, "reply from {}: time={} ms", target, ms),
        Err(Error::NOSYS) => uprintln!(sys, "ping: no network device"),
        Err(Error::HOSTUNREACH) => {
            uprintln!(sys, "ping: {}: host unreachable (no ARP reply)", target)
        }
        Err(Error::TIMEDOUT) => {
            uprintln!(sys, "ping: {}: timed out (no ICMP reply)", target)
        }
        Err(e) => uprintln!(sys, "ping: {}: {}", target, e),
    }
}

/// The last component of a path, without a trailing slash:
/// `"/hello.txt"` -> `"hello.txt"`, `"hello.txt"` -> `"hello.txt"`.
/// Used for `ls` on a file (Unix prints the basename).
pub fn basename(path: &str) -> &str {
    let path = path.trim_end_matches('/');
    match path.rfind('/') {
        Some(i) => &path[i + 1..],
        None => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustos_libc::{MockBackend, SYS_CLOSE, SYS_OPEN};

    /// A mock ready for coreutils: writes report their full length
    /// (`default_return` 4096), so `mock.output` captures whole
    /// lines; opens and file reads are scripted per test.
    fn mock() -> MockBackend {
        let mut m = MockBackend::new();
        m.default_return = 4096;
        m
    }

    fn output(m: &MockBackend) -> String {
        String::from_utf8_lossy(&m.output).into_owned()
    }

    #[test]
    fn ls_lists_sorted_one_per_line_and_closes() {
        let mut m = mock();
        m.push_open_fd(3);
        // Creation order in the mock is unsorted on purpose: the
        // sort in `ls` is what orders the output.
        m.push_file_read(b"hello.txt\n");
        m.push_file_read(b"etc/\n");
        m.push_file_read(b"README.txt\n");
        {
            let mut sys = Syscalls::new(&mut m);
            ls(&mut sys, Some("/"));
        }
        assert_eq!(output(&m), "README.txt\netc/\nhello.txt\n");
        // The open carried O_DIRECTORY, and the fd was closed.
        assert_eq!(m.calls_for(SYS_OPEN).len(), 1);
        assert_eq!(m.calls_for(SYS_OPEN)[0].a1, O_DIRECTORY as u64);
        assert_eq!(m.open_paths, vec![b"/".to_vec()]);
        assert_eq!(m.calls_for(SYS_CLOSE).len(), 1);
        assert_eq!(m.calls_for(SYS_CLOSE)[0].a0, 3);
    }

    #[test]
    fn ls_defaults_to_root() {
        let mut m = mock();
        m.push_open_fd(3);
        m.push_file_read(b""); // empty dir: EOF at once
        {
            let mut sys = Syscalls::new(&mut m);
            ls(&mut sys, None);
        }
        assert_eq!(m.open_paths, vec![b"/".to_vec()]);
        assert_eq!(output(&m), "");
    }

    #[test]
    fn ls_missing_reports_no_such_file() {
        let mut m = mock();
        m.push_open_fd(-2);
        {
            let mut sys = Syscalls::new(&mut m);
            ls(&mut sys, Some("/nope"));
        }
        assert_eq!(output(&m), "ls: /nope: No such file or directory\n");
        assert_eq!(m.calls_for(SYS_CLOSE).len(), 0);
    }

    #[test]
    fn ls_on_a_file_prints_just_the_basename() {
        let mut m = mock();
        m.push_open_fd(-20);
        {
            let mut sys = Syscalls::new(&mut m);
            ls(&mut sys, Some("/hello.txt"));
        }
        assert_eq!(output(&m), "hello.txt\n");
    }

    #[test]
    fn basename_strips_dirs_and_trailing_slashes() {
        assert_eq!(basename("/hello.txt"), "hello.txt");
        assert_eq!(basename("hello.txt"), "hello.txt");
        assert_eq!(basename("/etc/motd"), "motd");
        assert_eq!(basename("/etc/"), "etc");
    }

    #[test]
    fn cat_streams_chunks_verbatim_and_closes() {
        let mut m = mock();
        m.push_open_fd(3);
        m.push_file_read(b"Hello ");
        m.push_file_read(b"from RustOS!\n");
        {
            let mut sys = Syscalls::new(&mut m);
            cat(&mut sys, Some("/hello.txt"));
        }
        assert_eq!(output(&m), "Hello from RustOS!\n");
        assert_eq!(m.open_paths, vec![b"/hello.txt".to_vec()]);
        assert_eq!(m.calls_for(SYS_CLOSE).len(), 1);
        // No newline is added: a file without a trailing newline
        // prints without one.
        let mut m = mock();
        m.push_open_fd(3);
        m.push_file_read(b"no-newline");
        {
            let mut sys = Syscalls::new(&mut m);
            cat(&mut sys, Some("/x"));
        }
        assert_eq!(output(&m), "no-newline");
    }

    #[test]
    fn cat_errors_and_usage() {
        let mut m = mock();
        m.push_open_fd(-2);
        {
            let mut sys = Syscalls::new(&mut m);
            cat(&mut sys, Some("/missing"));
        }
        assert_eq!(output(&m), "cat: /missing: No such file or directory\n");
        let mut m = mock();
        m.push_open_fd(-21);
        {
            let mut sys = Syscalls::new(&mut m);
            cat(&mut sys, Some("/etc"));
        }
        assert_eq!(output(&m), "cat: /etc: Is a directory\n");
        let mut m = mock();
        {
            let mut sys = Syscalls::new(&mut m);
            cat(&mut sys, None);
        }
        assert_eq!(output(&m), "usage: cat <path>\n");
        assert!(m.calls_for(SYS_OPEN).is_empty());
    }

    #[test]
    fn uname_and_clear() {
        let mut m = mock();
        {
            let mut sys = Syscalls::new(&mut m);
            uname(&mut sys);
            clear(&mut sys);
        }
        assert_eq!(output(&m), "RustOS 0.1.0 x86_64 rustos\n\x1b[2J\x1b[H");
        assert_eq!(UNAME_STRING, "RustOS 0.1.0 x86_64 rustos");
        assert_eq!(VERSION, "RustOS 0.1.0");
    }

    #[test]
    fn write_creates_and_writes_text_plus_newline() {
        // Batch 15: open with O_WRONLY|O_CREAT|O_TRUNC, write
        // "hello rustos" + "\n" (13 bytes) to the fd, close it,
        // and print nothing on success.
        let mut m = mock();
        m.default_return = 13;
        m.push_open_fd(3);
        {
            let mut sys = Syscalls::new(&mut m);
            write(&mut sys, Some("/note.txt"), "hello rustos");
        }
        assert_eq!(output(&m), "");
        assert_eq!(m.open_paths, vec![b"/note.txt".to_vec()]);
        assert_eq!(m.calls_for(SYS_OPEN).len(), 1);
        assert_eq!(
            m.calls_for(SYS_OPEN)[0].a1,
            (O_WRONLY | O_CREAT | O_TRUNC) as u64
        );
        let writes = m.calls_for(rustos_libc::SYS_WRITE);
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].a0, 3);
        assert_eq!(writes[0].a2, 13);
        assert_eq!(m.calls_for(SYS_CLOSE).len(), 1);
        assert_eq!(m.calls_for(SYS_CLOSE)[0].a0, 3);
    }

    #[test]
    fn write_reports_readonly_nospc_and_short_write() {
        // -EBADF: the disk fs is not mounted (ramdisk root fs).
        let mut m = mock();
        m.push_open_fd(-9);
        {
            let mut sys = Syscalls::new(&mut m);
            write(&mut sys, Some("/note.txt"), "hello rustos");
        }
        assert_eq!(
            output(&m),
            "write: /note.txt: read-only filesystem (disk partition not mounted)\n"
        );
        // -ENOSPC: the disk partition is full.
        let mut m = mock();
        m.push_open_fd(-28);
        {
            let mut sys = Syscalls::new(&mut m);
            write(&mut sys, Some("/note.txt"), "hello rustos");
        }
        assert_eq!(
            output(&m),
            "write: /note.txt: No space left on device\n"
        );
        // Short write: the kernel wrote fewer bytes than asked.
        // Scripted (not default_return): a default of 5 would
        // truncate the error line the mock captures from stdout.
        let mut m = mock();
        m.push_returns(&[5]);
        m.push_open_fd(3);
        {
            let mut sys = Syscalls::new(&mut m);
            write(&mut sys, Some("/note.txt"), "hello rustos");
        }
        assert_eq!(
            output(&m),
            "write: /note.txt: short write (5 of 13 bytes)\n"
        );
        assert_eq!(m.calls_for(SYS_CLOSE).len(), 1);
    }

    #[test]
    fn write_usage_on_missing_path_or_text() {
        let mut m = mock();
        {
            let mut sys = Syscalls::new(&mut m);
            write(&mut sys, None, "hello");
            write(&mut sys, Some("/note.txt"), "");
        }
        assert_eq!(
            output(&m),
            "usage: write <path> <text>\nusage: write <path> <text>\n"
        );
        assert!(m.calls_for(SYS_OPEN).is_empty());
    }

    #[test]
    fn parse_ipv4_accepts_dotted_quads_only() {
        assert_eq!(parse_ipv4("10.0.2.2"), Some([10, 0, 2, 2]));
        assert_eq!(parse_ipv4("0.0.0.0"), Some([0, 0, 0, 0]));
        assert_eq!(parse_ipv4("255.255.255.255"), Some([255, 255, 255, 255]));
        assert_eq!(parse_ipv4("10.0.2"), None);
        assert_eq!(parse_ipv4("10.0.2.2.1"), None);
        assert_eq!(parse_ipv4("10.0.2.256"), None);
        assert_eq!(parse_ipv4("10.0.2.x"), None);
        assert_eq!(parse_ipv4("10.0.2."), None);
        assert_eq!(parse_ipv4(""), None);
        assert_eq!(parse_ipv4("10.0.2.02"), Some([10, 0, 2, 2]));
    }

    #[test]
    fn ping_prints_the_rtt_and_packs_the_target() {
        use rustos_libc::SYS_PING;
        let mut m = mock();
        m.push_returns(&[3]);
        {
            let mut sys = Syscalls::new(&mut m);
            ping(&mut sys, Some("10.0.2.2"));
        }
        assert_eq!(output(&m), "reply from 10.0.2.2: time=3 ms\n");
        let calls = m.calls_for(SYS_PING);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].a0, 0x0a000202);
    }

    #[test]
    fn ping_defaults_to_the_gateway() {
        use rustos_libc::SYS_PING;
        let mut m = mock();
        m.push_returns(&[1]);
        {
            let mut sys = Syscalls::new(&mut m);
            ping(&mut sys, None);
        }
        assert_eq!(output(&m), "reply from 10.0.2.2: time=1 ms\n");
        assert_eq!(m.calls_for(SYS_PING)[0].a0, 0x0a000202);
    }

    #[test]
    fn ping_bad_address_prints_usage_and_never_traps() {
        use rustos_libc::SYS_PING;
        let mut m = mock();
        {
            let mut sys = Syscalls::new(&mut m);
            ping(&mut sys, Some("10.0.2.256"));
            ping(&mut sys, Some("gateway"));
        }
        assert_eq!(
            output(&m),
            "usage: ping [ip] (e.g. ping 10.0.2.2)\nusage: ping [ip] (e.g. ping 10.0.2.2)\n"
        );
        assert!(m.calls_for(SYS_PING).is_empty());
    }

    #[test]
    fn ping_errors_print_plain_lines() {
        // One mock per error: a write consumes the next
        // scripted return, so three errors in one mock would
        // mis-assign the returns.
        for (ret, line) in [
            (-38, "ping: no network device\n"),
            (-113, "ping: 10.0.2.2: host unreachable (no ARP reply)\n"),
            (-110, "ping: 10.0.2.2: timed out (no ICMP reply)\n"),
        ] {
            let mut m = mock();
            m.push_returns(&[ret]);
            {
                let mut sys = Syscalls::new(&mut m);
                ping(&mut sys, Some("10.0.2.2"));
            }
            assert_eq!(output(&m), line);
        }
    }
}
