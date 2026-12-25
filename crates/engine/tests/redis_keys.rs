//! Against the local Redis, in database 9, which these tests own: npm run db:up, npm run test:db.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use nova_engine::history::Store;
use nova_engine::redis_keys::{Change, Filter, KeyError, KeyView, Server};
use redis::aio::MultiplexedConnection;

const URL: &str = "redis://127.0.0.1:16379/9";

async fn setup() -> (Server, Store, MultiplexedConnection) {
    let con = redis::Client::open(URL).unwrap().get_multiplexed_async_connection().await.unwrap();
    (Server::open(URL, false).await.unwrap(), Store::in_memory().unwrap(), con)
}

async fn run(con: &mut MultiplexedConnection, line: &str) {
    let mut words = line.split(' ');
    let mut c = redis::cmd(words.next().unwrap());
    for w in words {
        c.arg(w);
    }
    c.exec_async(con).await.unwrap();
}

fn change(id: &str, was: Option<&str>, now: Option<&str>) -> Change {
    Change { id: id.into(), was: was.map(Into::into), now: now.map(Into::into) }
}

fn rows(v: &KeyView) -> Vec<(&str, &str)> {
    v.rows.iter().map(|r| (r.id.as_str(), r.value.as_str())).collect()
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn edits_every_kind_and_undoes_it() {
    let (s, h, mut con) = setup().await;
    run(&mut con, "DEL e:s e:h e:set e:z e:l e:j").await;
    run(&mut con, "SET e:s old EX 1000").await;
    run(&mut con, "HSET e:h a 1 b 2").await;
    run(&mut con, "SADD e:set x y").await;
    run(&mut con, "ZADD e:z 1000 m 5 n").await;
    run(&mut con, "RPUSH e:l one two").await;
    run(&mut con, r#"JSON.SET e:j $ {"price":{"amount":18.5},"tags":["a"]}"#).await;
    let cases = [
        ("e:s", vec![change("", Some("old"), Some("new é"))], vec![("", "new é")]),
        ("e:h", vec![change("a", Some("1"), Some("9")), change("b", Some("2"), None), change("c", None, Some("3"))], vec![("a", "9"), ("c", "3")]),
        ("e:set", vec![change("x", Some(""), None), change("w", None, Some(""))], vec![("w", ""), ("y", "")]),
        ("e:z", vec![change("n", Some("5"), Some("2e3"))], vec![("n", "2000"), ("m", "1000")]),
        ("e:l", vec![change("1", Some("two"), Some("2"))], vec![("0", "one"), ("1", "2")]),
        ("e:j", vec![change(r#"$["price"]["amount"]"#, Some("18.5"), Some("20"))], vec![(r#"$["price"]["amount"]"#, "20"), (r#"$["tags"][0]"#, "\"a\"")]),
    ];
    for (key, changes, want) in cases {
        let before = s.read(key).await.unwrap().unwrap();
        let after = s.edit(&h, key, &changes).await.unwrap().unwrap();
        assert_eq!(rows(&after), want, "{key}");
        let by: Vec<_> = h.versions(&s.name, key).unwrap().into_iter().map(|v| v.by).collect();
        assert_eq!(by, ["First seen", "You"], "{key}");
        let back: Vec<_> = changes.into_iter().map(|c| Change { was: c.now, now: c.was, ..c }).collect();
        let undone = s.edit(&h, key, &back).await.unwrap().unwrap();
        assert_eq!(rows(&undone), rows(&before), "{key} undone");
        if key == "e:s" {
            assert!(undone.ttl.is_some_and(|t| t > 900_000), "the expiry must survive an edit");
        }
    }
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn never_overwrites_someone_elses_change() {
    let (s, h, mut con) = setup().await;
    run(&mut con, "DEL c:h c:t").await;
    run(&mut con, "HSET c:h a 1 b 2").await;
    // The user saw a = 1; another client has since written 5.
    run(&mut con, "HSET c:h a 5").await;
    let r = s.edit(&h, "c:h", &[change("b", Some("2"), Some("3")), change("a", Some("1"), Some("2"))]).await;
    assert!(matches!(r, Err(KeyError::Conflict)), "{r:?}");
    assert_eq!(rows(&s.read("c:h").await.unwrap().unwrap()), [("a", "5"), ("b", "2")], "nothing is written, not even the clean change");
    // Adding a field that has appeared meanwhile is a conflict too.
    assert!(matches!(s.edit(&h, "c:h", &[change("a", None, Some("x"))]).await, Err(KeyError::Conflict)));
    assert!(matches!(s.edit(&h, "c:nope", &[change("a", None, Some("x"))]).await, Err(KeyError::Gone)));
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn a_race_loses_no_update() {
    // Other clients add one with HINCRBY while we add one by read, then edit.
    // If a single write slipped between our check and our write, the sum would be short.
    let (s, h, mut con) = setup().await;
    run(&mut con, "DEL r:h").await;
    run(&mut con, "HSET r:h n 0").await;
    let other = tokio::spawn(async move {
        for _ in 0..400 {
            run(&mut con, "HINCRBY r:h n 1").await;
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });
    let (mut ours, mut conflicts) = (0, 0);
    while !other.is_finished() {
        let n = s.read("r:h").await.unwrap().unwrap().rows[0].value.clone();
        let next = (n.parse::<i64>().unwrap() + 1).to_string();
        match s.edit(&h, "r:h", &[change("n", Some(&n), Some(&next))]).await {
            Ok(_) => ours += 1,
            Err(KeyError::Conflict) => conflicts += 1,
            Err(e) => panic!("{e}"),
        }
    }
    other.await.unwrap();
    let total: i64 = s.read("r:h").await.unwrap().unwrap().rows[0].value.parse().unwrap();
    assert_eq!(total, 400 + ours, "{ours} written, {conflicts} refused");
    assert!(conflicts > 0, "the race never happened, so this proved nothing");
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn read_only_refuses_every_write() {
    let (s, h, mut con) = setup().await;
    run(&mut con, "SET ro:s v").await;
    s.edit(&h, "ro:s", &[change("", Some("v"), Some("w"))]).await.unwrap();
    let version = h.versions(&s.name, "ro:s").unwrap()[0].id;
    s.set_read_only(true);
    assert!(matches!(s.edit(&h, "ro:s", &[change("", Some("w"), Some("x"))]).await, Err(KeyError::ReadOnly)));
    assert!(matches!(s.delete(&h, "ro:s").await, Err(KeyError::ReadOnly)));
    assert!(matches!(s.set_expiry("ro:s", Some(5)).await, Err(KeyError::ReadOnly)));
    assert!(matches!(s.restore(&h, "ro:s", version).await, Err(KeyError::ReadOnly)));
    assert_eq!(rows(&s.read("ro:s").await.unwrap().unwrap()), [("", "w")]);
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn deletes_and_restores_whole_keys() {
    let (s, h, mut con) = setup().await;
    run(&mut con, "DEL d:z").await;
    run(&mut con, "ZADD d:z 1.5 a 2 b").await;
    run(&mut con, "EXPIRE d:z 500").await;
    s.delete(&h, "d:z").await.unwrap();
    assert!(s.read("d:z").await.unwrap().is_none());
    let v = h.versions(&s.name, "d:z").unwrap();
    assert!(v[0].can_restore && v[1].gone && !v[1].can_restore);
    let back = s.restore(&h, "d:z", v[0].id).await.unwrap().unwrap();
    assert_eq!(rows(&back), [("b", "2"), ("a", "1.5")]);
    assert!(back.ttl.is_some_and(|t| t > 400_000));
    assert_eq!(s.set_expiry("d:z", None).await.unwrap().unwrap().ttl, None);
    assert!(matches!(s.set_expiry("d:none", None).await, Err(KeyError::Gone)));
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn watching_records_other_clients() {
    let (s, h, mut con) = setup().await;
    run(&mut con, "DEL w:h").await;
    run(&mut con, "HSET w:h a 1").await;
    let (s, h, stop) = (Arc::new(s), Arc::new(h), Arc::new(AtomicBool::new(false)));
    let task = tokio::spawn({
        let (s, h, stop) = (s.clone(), h.clone(), stop.clone());
        async move { s.watch(&h, "w:h", &stop, || {}).await }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    run(&mut con, "HSET w:h a 2").await;
    tokio::time::sleep(Duration::from_millis(2300)).await;
    stop.store(true, Ordering::Relaxed);
    task.await.unwrap().unwrap();
    let by: Vec<_> = h.versions(&s.name, "w:h").unwrap().into_iter().map(|v| (v.by, v.changes)).collect();
    assert_eq!(by, [("First seen".to_owned(), 0), ("Another client".to_owned(), 1)]);
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn finds_keys_and_reads_big_ones_in_part() {
    let (s, h, mut con) = setup().await;
    run(&mut con, "DEL f:big").await;
    run(&mut con, "SET f:[odd]*name 1").await;
    let names = async |t: &str| s.find(t, None, None).await.unwrap().keys.into_iter().map(|k| k.key).collect::<Vec<_>>();
    assert_eq!(names("[odd]").await, ["f:[odd]*name"], "brackets are part of the name");
    assert_eq!(names("f:?odd*").await, ["f:[odd]*name"], "a star makes it a pattern");
    let mut p = redis::pipe();
    for i in 0..70_000 {
        p.cmd("HSET").arg("f:big").arg(format!("field{i}")).arg("x".repeat(40)).ignore();
    }
    p.exec_async(&mut con).await.unwrap();
    let v = s.read("f:big").await.unwrap().unwrap();
    assert!(v.big && v.truncated && v.length == 70_000 && v.rows.len() == 500, "{} {:?}", v.rows.len(), v.bytes);
    // Too big to copy: an edit still works and is undoable, a delete is refused.
    let r = v.rows[0].clone();
    s.edit(&h, "f:big", &[change(&r.id, Some(&r.value), Some("y"))]).await.unwrap();
    assert!(h.versions(&s.name, "f:big").unwrap().iter().all(|v| !v.can_restore));
    assert!(matches!(s.delete(&h, "f:big").await, Err(KeyError::Invalid(_))));
    run(&mut con, "DEL f:big").await;
    run(&mut con, "XADD f:s * order 1").await;
    let _ = redis::cmd("XGROUP").arg("CREATE").arg("f:s").arg("emails").arg("0").exec_async(&mut con).await;
    let st = s.read("f:s").await.unwrap().unwrap().stream.unwrap();
    assert_eq!(st.entries[0].fields, [("order".to_owned(), "1".to_owned())]);
    assert!(st.groups[0].name == "emails" && st.groups[0].lag.is_some());
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn finds_only_the_keys_of_a_group() {
    let (s, _, mut con) = setup().await;
    for line in ["DEL g:never g:hour g:day g:hash", "SET g:never 1", "SET g:hour 1 EX 600", "SET g:day 1 EX 7200", "HSET g:hash a 1"] {
        run(&mut con, line).await;
    }
    let names = async |filter| {
        let mut keys: Vec<String> = s.find("g:*", None, Some(filter)).await.unwrap().keys.into_iter().map(|k| k.key).collect();
        keys.sort();
        keys
    };
    assert_eq!(names(Filter::Ttl(0)).await, ["g:hash", "g:never"], "never expires");
    assert_eq!(names(Filter::Ttl(1)).await, ["g:hour"]);
    assert_eq!(names(Filter::Ttl(2)).await, ["g:day"]);
    assert_eq!(names(Filter::Types(1)).await, ["g:hash"]);
    assert_eq!(names(Filter::Idle(0)).await, ["g:day", "g:hash", "g:hour", "g:never"], "all used just now");
    assert!(names(Filter::Idle(3)).await.is_empty());
    // The way the window sends it.
    let f: Filter = serde_json::from_str(r#"{"mode":"ttl","index":0}"#).unwrap();
    assert_eq!(f, Filter::Ttl(0));
}
