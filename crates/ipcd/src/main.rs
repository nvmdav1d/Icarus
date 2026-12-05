//! steamac-ipcd: answers `com.valvesoftware.steam.ipctool` so a Mac game's libsteam_api loads our
//! steamclient.dylib. Started as a plain child process by runner::macsteam, once, and shared by
//! every game.
//!
//! Usage: steamac-ipcd [--register] <steamac pid> <path whose directory holds steamclient.dylib>
//! `--register` publishes the name with the deprecated bootstrap_register instead of check-in.
//! Exits when the steamac pid is gone; it is not restarted.
use ipcd::{mach, parse, reply, PATH_MAX, SERVICE};

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let register = args.first().is_some_and(|a| a == "--register");
    if register {
        args.remove(0);
    }
    let (Some(pid), Some(path)) = (
        args.first().and_then(|p| p.parse::<i32>().ok()),
        args.get(1),
    ) else {
        eprintln!("usage: steamac-ipcd [--register] <pid> <path>");
        std::process::exit(2);
    };
    if path.len() >= PATH_MAX || !path.contains('/') {
        eprintln!("ipcd: path must contain '/' and be < {PATH_MAX} bytes");
        std::process::exit(2);
    }
    let port = if register {
        mach::register(SERVICE)
    } else {
        mach::check_in(SERVICE)
    };
    let port = match port {
        Ok(p) => p,
        Err(k) => {
            eprintln!(
                "ipcd: {} {SERVICE} failed: {k:#x}",
                if register { "register" } else { "check_in" }
            );
            std::process::exit(1);
        }
    };
    eprintln!("ipcd: serving {SERVICE} (pid {pid}, path {path})");
    let mut buf = mach::Buf([0; 0x400]);
    loop {
        match mach::receive(port, &mut buf, 5000) {
            Ok(n) => {
                let Some(req) = parse(&buf.0[..n.min(buf.0.len())]) else {
                    eprintln!("ipcd: short message ({n} bytes)");
                    continue;
                };
                let out = reply(&req, pid as u32, path.as_bytes());
                eprintln!(
                    "ipcd: msg bits={:#x} size={:#x} id={:#x} code={:#x} arg={:#x} -> {}",
                    req.bits,
                    req.size,
                    req.id,
                    req.code,
                    req.arg,
                    if out.is_some() { "reply" } else { "no reply" }
                );
                match out {
                    Some(m) => {
                        if let Err(k) = mach::send(&m, 1000) {
                            eprintln!("ipcd: reply failed: {k:#x}");
                        }
                    }
                    // Drop the send right the message carried, or it leaks per message.
                    None if req.remote != 0 => mach::deallocate(req.remote),
                    None => {}
                }
            }
            Err(mach::RCV_TIMED_OUT) => {
                if !alive(pid) {
                    eprintln!("ipcd: pid {pid} gone, exiting");
                    return;
                }
            }
            Err(k) => {
                eprintln!("ipcd: receive failed: {k:#x}");
                std::process::exit(1);
            }
        }
    }
}
