//! Fills one local Redis database with the shop from the design canvas.
//! cargo run --release -p nova-engine --example seed_redis -- <keys> <db>
use std::time::Instant;

const URL: &str = "redis://127.0.0.1:16379";
const HOUR: u64 = 3600;
const DAY: u64 = 24 * HOUR;

/// name, share of keys, type, longest expiry in seconds (0: never), value size, sub-prefixes
type Kind = (&'static str, f64, &'static str, u64, usize, &'static [&'static str]);
const KINDS: &[Kind] = &[
    ("cache:page", 0.256, "string", HOUR, 420, &["category", "product", "home", "blog", "help"]),
    ("cache:search", 0.150, "string", DAY, 380, &["suggest", "results", "facets"]),
    ("cache:image-meta", 0.142, "hash", 0, 30, &["thumb", "hero", "avatar"]),
    ("session:web", 0.210, "hash", DAY, 24, &["eu", "us", "apac"]),
    ("session:mobile", 0.096, "hash", 30 * DAY, 30, &["ios", "android"]),
    ("cart:active", 0.042, "hash", DAY, 60, &["member", "guest"]),
    ("cart:abandoned", 0.022, "hash", 0, 60, &["2026-10", "2026-11", "older"]),
    ("product:detail", 0.020, "json", 0, 900, &["coffee", "gear", "gift"]),
    ("product:tags", 0.005, "set", 0, 12, &["origin", "roast"]),
    ("product:stock", 0.019, "string", 0, 4, &["hanoi", "berlin"]),
    ("rate:ip", 0.028, "string", HOUR, 2, &["login", "api"]),
    ("rate:user", 0.010, "string", HOUR, 2, &["api", "search"]),
];

/// Emptying a big database can take seconds.
fn patient() -> redis::AsyncConnectionConfig {
    redis::AsyncConnectionConfig::new().set_response_timeout(Some(std::time::Duration::from_secs(60)))
}

#[tokio::main]
async fn main() -> redis::RedisResult<()> {
    let mut args = std::env::args().skip(1).map(|a| a.parse::<u64>().expect("a number"));
    let (total, db) = (args.next().unwrap_or(50_000), args.next().unwrap_or(0));
    let started = Instant::now();
    let client = redis::Client::open(format!("{URL}/{db}"))?;
    let mut con = client.get_multiplexed_async_connection_with_config(&patient()).await?;
    redis::cmd("FLUSHDB").exec_async(&mut con).await?;

    let mut tasks = tokio::task::JoinSet::new();
    const TASKS: u64 = 8;
    for t in 0..TASKS {
        let client = client.clone();
        tasks.spawn(async move {
            let mut con = client.get_multiplexed_async_connection_with_config(&patient()).await?;
            let mut p = redis::pipe();
            let mut n = 0;
            for (k, kind) in KINDS.iter().enumerate() {
                let count = (total as f64 * kind.1) as u64;
                for i in (t..count).step_by(TASKS as usize) {
                    write_key(&mut p, kind, i, mix(i * 31 + k as u64));
                    n += 1;
                    if n % 1000 == 0 {
                        send(&mut p, &mut con).await?;
                    }
                }
            }
            send(&mut p, &mut con).await
        });
    }
    while let Some(r) = tasks.join_next().await {
        r.expect("seeding task")?;
    }

    // A few keys that are big on their own, sized with the rest.
    let mut p = redis::pipe();
    for i in 0..total / 25 {
        p.cmd("XADD").arg("orders:stream").arg("*").arg("order").arg(i).arg("total").arg(mix(i) % 9000).ignore();
        p.cmd("LPUSH").arg(["orders:queue:pack", "orders:queue:refund"][(i % 2) as usize]).arg(i).ignore();
        let week = 40 + i % 13;
        p.cmd("ZADD").arg(format!("leaderboard:weekly:2026-w{week}")).arg(mix(i) % 10_000).arg(format!("player{}", i / 13)).ignore();
        p.cmd("ZADD").arg("leaderboard:alltime").arg(mix(i) % 90_000).arg(format!("player{i}")).ignore();
        if i % 1000 == 999 {
            send(&mut p, &mut con).await?;
        }
    }
    send(&mut p, &mut con).await?;
    let size: u64 = redis::cmd("DBSIZE").query_async(&mut con).await?;
    println!("Redis db {db}: {size} keys in {:.1}s", started.elapsed().as_secs_f32());
    Ok(())
}

/// Sends what's queued, which may be nothing: Redis refuses an empty pipeline.
async fn send(p: &mut redis::Pipeline, con: &mut redis::aio::MultiplexedConnection) -> redis::RedisResult<()> {
    if !p.is_empty() {
        p.exec_async(con).await?;
        p.clear();
    }
    Ok(())
}

fn write_key(p: &mut redis::Pipeline, &(name, _, kind, ttl, size, subs): &Kind, i: u64, r: u64) {
    let key = format!("{name}:{}:{:08x}", subs[(r % subs.len() as u64) as usize], i);
    let text = |n: usize| "x".repeat(n / 2 + (r >> 8) as usize % n.max(1));
    match kind {
        "string" => p.cmd("SET").arg(&key).arg(text(size)).ignore(),
        "json" => p.cmd("JSON.SET").arg(&key).arg("$").arg(format!(r#"{{"name":"Kenya AA","price":{{"amount":{},"currency":"USD"}},"about":"{}"}}"#, r % 90, text(size))).ignore(),
        "set" => p.cmd("SADD").arg(&key).arg(text(size)).arg("washed").arg("natural").ignore(),
        _ => p.cmd("HSET").arg(&key).arg("user_id").arg(r % 48_000).arg("locale").arg("de-DE").arg("data").arg(text(size)).ignore(),
    };
    if ttl > 0 {
        p.cmd("EXPIRE").arg(&key).arg(60 + r % ttl).ignore();
    }
}

fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}
