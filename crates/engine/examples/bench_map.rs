//! Checks the map's targets on the 5M key database (npm run db:seed-big):
//! first picture within 2 s, and under 1 ms added for other clients.
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nova_engine::redis_map::{Node, Snapshot, scan};

const URL: &str = "redis://127.0.0.1:16379/1";

/// Another app's view: one small GET at a time, timed.
async fn other_client(stop: Arc<AtomicBool>) -> Vec<f64> {
    let client = redis::Client::open(URL).unwrap();
    let mut con = client.get_multiplexed_async_connection().await.unwrap();
    let mut ms = Vec::new();
    while !stop.load(Relaxed) {
        let t = Instant::now();
        let _: Option<Vec<u8>> = redis::cmd("GET").arg("bench:none").query_async(&mut con).await.unwrap();
        ms.push(t.elapsed().as_secs_f64() * 1000.0);
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    ms.sort_by(f64::total_cmp);
    ms
}

/// Calls and server-side microseconds so far, for the commands a scan sends.
async fn server_time() -> Vec<(String, f64, f64)> {
    let client = redis::Client::open(URL).unwrap();
    let mut con = client.get_multiplexed_async_connection().await.unwrap();
    let info: String = redis::cmd("INFO").arg("commandstats").query_async(&mut con).await.unwrap();
    let read = |c: &str| {
        let line = info.lines().find_map(|l| l.strip_prefix(&format!("cmdstat_{c}:"))).unwrap_or("");
        let field = |f: &str| line.split(',').find_map(|p| p.strip_prefix(f)).and_then(|v| v.parse().ok()).unwrap_or(0.0);
        (c.to_owned(), field("calls="), field("usec="))
    };
    ["scan", "type", "pttl", "memory|usage", "object|idletime"].map(read).to_vec()
}

#[tokio::main]
async fn main() {
    let watch = || {
        let stop = Arc::new(AtomicBool::new(false));
        (stop.clone(), tokio::spawn(other_client(stop)))
    };
    let (stop, task) = watch();
    tokio::time::sleep(Duration::from_secs(5)).await;
    stop.store(true, Relaxed);
    let before = task.await.unwrap();

    let work = server_time().await;
    let (stop, task) = watch();
    let mut shots: Vec<Snapshot> = Vec::new();
    let started = Instant::now();
    let mut first = 0;
    scan(URL, Duration::from_millis(400), &AtomicBool::new(false), |s| {
        if shots.is_empty() {
            first = started.elapsed().as_millis();
        }
        shots.push(s);
    })
    .await
    .expect("scan");
    stop.store(true, Relaxed);
    let during = task.await.unwrap();

    let work: Vec<_> = work.into_iter().zip(server_time().await).map(|((c, n0, t0), (_, n, t))| (c, n - n0, t - t0)).collect();

    let end = shots.last().unwrap();
    println!("{:?} {}, {} keys, {:.2} GB used", end.server, end.version, end.total_keys, end.used_memory.unwrap_or(0) as f64 / 1e9);
    println!("first picture   {first} ms, from {} keys", shots[0].scanned);
    println!("full scan       {:.1} s, {} pictures", end.elapsed_ms as f64 / 1000.0, shots.len());
    println!("sizes add up to {:.2} GB", end.root.bytes / 1e9);
    for (label, at) in [("p50", 0.5), ("p99", 0.99), ("p99.9", 0.999)] {
        let p = |v: &[f64]| v[((v.len() - 1) as f64 * at) as usize];
        println!("other client {label} {:.2} ms idle, {:.2} ms during the scan, {:+.2} ms", p(&before), p(&during), p(&during) - p(&before));
    }
    for (c, calls, us) in &work {
        println!("  server: {c:<16} {calls:>8.0} calls, {:>6.1} us each", us / calls);
    }
    let busy: f64 = work.iter().map(|w| w.2).sum();
    println!("server busy with the scan {:.0}% of the time", busy / 1e4 / (end.elapsed_ms as f64 / 1000.0));
    println!("\nshare of memory  first picture  final");
    let share = |s: &Snapshot, n: &Node| s.root.children.iter().find(|c| c.name == n.name).map_or(0.0, |c| c.bytes / s.root.bytes * 100.0);
    for n in &end.root.children {
        println!("  {:<14} {:>10.1}% {:>8.1}%", n.name, share(&shots[0], n), share(end, n));
    }
}
