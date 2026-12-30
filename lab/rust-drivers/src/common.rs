use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// A proxy to `server` that adds `round_trip` to each round trip, half each way. Each chunk leaves a
/// fixed time after it arrived, so what was sent together arrives together, as on a longer line.
pub fn proxy(server: SocketAddr, round_trip: Duration) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let client = client.unwrap();
            let server = TcpStream::connect(server).unwrap();
            client.set_nodelay(true).unwrap();
            server.set_nodelay(true).unwrap();
            forward(client.try_clone().unwrap(), server.try_clone().unwrap(), round_trip / 2);
            forward(server, client, round_trip / 2);
        }
    });
    at
}

fn forward(mut from: TcpStream, mut to: TcpStream, delay: Duration) {
    let (sender, receiver) = mpsc::channel::<(Instant, Vec<u8>)>();
    std::thread::spawn(move || {
        let mut buf = vec![0; 64 * 1024];
        while let Ok(n @ 1..) = from.read(&mut buf) {
            if sender.send((Instant::now() + delay, buf[..n].to_vec())).is_err() {
                break;
            }
        }
    });
    std::thread::spawn(move || {
        for (due, chunk) in receiver {
            // The timer wakes some 60 µs late, so the last of the wait is spun.
            if let Some(left) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(left.saturating_sub(Duration::from_micros(150)));
                while Instant::now() < due {
                    std::hint::spin_loop();
                }
            }
            if to.write_all(&chunk).is_err() {
                break;
            }
        }
        let _ = to.shutdown(Shutdown::Both);
    });
}

pub fn report(driver: &str, what: &str, delay: &str, mut runs: Vec<Duration>) {
    runs.sort();
    let at = |q: f64| runs[((runs.len() - 1) as f64 * q) as usize].as_secs_f64() * 1000.0;
    println!("{driver}\t{what}\t{delay}\t{:.3}\t{:.3}\t{:.3}\t{}", at(0.5), at(0.1), at(0.9), runs.len());
}

/// How long each of `$runs` runs of `$body` took, after a tenth as many to warm up.
#[macro_export]
macro_rules! timed {
    ($runs:expr, $body:expr) => {{
        let runs: usize = $runs;
        let mut took = Vec::with_capacity(runs);
        for i in 0..runs + runs / 10 {
            let started = std::time::Instant::now();
            $body;
            if i >= runs / 10 {
                took.push(started.elapsed());
            }
        }
        took
    }};
}

pub const DELAYS: [(&str, u64); 3] = [("0 ms", 0), ("1 ms", 1), ("5 ms", 5)];

/// Fewer runs where each takes longer.
pub fn runs(delay: u64) -> usize {
    [2000, 1000][(delay > 0) as usize] / if delay == 5 { 4 } else { 1 }
}

/// The server, and a connection string for the app's role at another address.
pub fn server() -> (SocketAddr, impl Fn(SocketAddr) -> String) {
    let port: u16 = std::env::var("BENCH_PORT").expect("BENCH_PORT").parse().unwrap();
    let db = std::env::var("BENCH_DB").expect("BENCH_DB");
    (([127, 0, 0, 1], port).into(), move |at: SocketAddr| format!("postgres://bench_app@{at}/{db}"))
}
