//! `lag TARGET`: a slow or broken network in front of a server, for trying things by hand. Tests
//! use `pr_testbed::lag` directly.

use pr_testbed::lag::{Fault, Lag, Side};
use std::process::exit;
use std::time::Duration;

const HELP: &str = "\
A TCP proxy that makes a connection slow, narrow or broken.

Usage: lag [OPTIONS] HOST:PORT

  --listen HOST:PORT    where to accept connections [127.0.0.1, a free port]
  --rtt MS              time from a request to its answer, in milliseconds
  --up RATE             bytes per second from the client to the server, e.g. 500K or 2M
  --down RATE           bytes per second from the server to the client
  --cut WHERE           close the connection at this point
  --reset WHERE         break it with RST instead
  --stall WHERE         keep it open, but let nothing pass any more
  --repeat              on every connection, not only on the first that gets there

WHERE is client:BYTES or server:BYTES, the number of bytes that side has sent, or client:'text'
or server:'text' in quotation marks, the end of a text it sends. \\r and \\n work in texts.

  lag --rtt 50 --cut \"server:'a2 OK'\" 127.0.0.1:20144
";

fn fail(message: &str) -> ! {
    eprintln!("lag: {message}\nTry lag --help.");
    exit(2)
}

fn rate(text: &str) -> u64 {
    let (digits, factor) = match text.strip_suffix(['k', 'K']) {
        Some(d) => (d, 1000),
        None => text
            .strip_suffix(['m', 'M'])
            .map_or((text, 1), |d| (d, 1_000_000)),
    };
    match digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(factor))
    {
        Some(n) if n > 0 => n,
        _ => fail(&format!("{text:?} is not a rate")),
    }
}

fn fault(text: &str) -> Fault {
    let (side, at) = match text.split_once(':') {
        Some(("client", at)) => (Side::Client, at),
        Some(("server", at)) => (Side::Server, at),
        _ => fail(&format!("{text:?} does not start with client: or server:")),
    };
    if let Some(quoted) = at.strip_prefix('\'').and_then(|at| at.strip_suffix('\''))
        && !quoted.is_empty()
    {
        return Fault::after_text(side, quoted.replace("\\r", "\r").replace("\\n", "\n"));
    }
    match at.parse() {
        Ok(bytes) => Fault::after_bytes(side, bytes),
        Err(_) => fail(&format!(
            "{at:?} is neither a number nor a text in quotation marks"
        )),
    }
}

fn main() {
    let mut listen = "127.0.0.1:0".to_owned();
    let mut target = None;
    let mut rtt = Duration::ZERO;
    let (mut up, mut down) = (None, None);
    let mut faults = Vec::new();
    let mut repeat = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .unwrap_or_else(|| fail(&format!("{arg} needs a value")))
        };
        match arg.as_str() {
            "--listen" => listen = value(),
            "--rtt" => match value()
                .parse::<f64>()
                .ok()
                .and_then(|ms| Duration::try_from_secs_f64(ms / 1000.0).ok())
            {
                Some(time) => rtt = time,
                None => fail("--rtt needs a number of milliseconds"),
            },
            "--up" => up = Some(rate(&value())),
            "--down" => down = Some(rate(&value())),
            "--cut" => faults.push(fault(&value())),
            "--reset" => faults.push(fault(&value()).reset()),
            "--stall" => faults.push(fault(&value()).stall()),
            "--repeat" => repeat = true,
            "-h" | "--help" => return print!("{HELP}"),
            _ if arg.starts_with('-') || target.is_some() => {
                fail(&format!("unexpected argument {arg:?}"))
            }
            _ => target = Some(arg),
        }
    }
    let Some(target) = target else {
        fail("which server?")
    };
    let lag = match Lag::listen(&listen, &target) {
        Ok(lag) => lag,
        Err(e) => fail(&format!("cannot forward {listen} to {target}: {e}")),
    };
    lag.set_rtt(rtt);
    lag.set_bandwidth(up, down);
    for fault in faults {
        lag.inject(if repeat { fault.repeated() } else { fault });
    }
    println!("{} -> {target}", lag.address());

    // Reports whenever there was activity and then a pause.
    let state = || {
        (
            lag.connections(),
            lag.open_connections(),
            lag.bytes(Side::Client),
            lag.bytes(Side::Server),
            lag.fired(),
        )
    };
    let (mut last, mut reported) = (state(), state());
    let mut trips = 0;
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let now = state();
        if now == last && now != reported {
            let total = lag.round_trips();
            println!(
                "{} connections, {} open; {} bytes up, {} down; {} round trips since the last line{}",
                now.0,
                now.1,
                now.2,
                now.3,
                total - trips,
                if now.4 > reported.4 { "; fault!" } else { "" }
            );
            (reported, trips) = (now, total);
        }
        last = now;
    }
}
