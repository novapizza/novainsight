//! Against the local PostgreSQL and SQL Server: plans are asked for, nothing is run.
use std::time::Duration;

use nova_engine::sql::{Database, Event, Row};

const PG: &str = "postgres://nova:nova-dev@127.0.0.1:15432/shop";
const MS: &str = "sqlserver://sa:Nova-dev-2026@127.0.0.1:11433/Billing?trustServerCertificate=true";

async fn rows(db: &Database, sql: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    db.run(sql, true, Duration::from_secs(60), |e| if let Event::Rows(r) = e { rows.extend(r) }).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    rows
}

async fn refunds(db: &Database, table: &str) -> String {
    rows(db, &format!("select count(*) from {table}")).await[0][0].clone().unwrap()
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn postgres_plans_without_running() {
    let db = Database::open(PG, false, false).await.unwrap();
    let before = refunds(&db, "refunds").await;
    let plan = db.plan("select o.id, c.name from orders o join customers c on c.id = o.customer_id where o.status = 'refunded' order by o.total desc limit 20").await.unwrap();
    assert!(plan.starts_with('[') && plan.contains("\"Node Type\"") && plan.contains("\"Relation Name\": \"orders\""), "{plan}");
    // Asked with all there is to say: the schema of each table and the columns each step gives.
    assert!(plan.contains("\"Schema\": \"public\"") && plan.contains("\"Output\": [\"o.id\", \"c.name\""), "{plan}");
    // A write is planned too, and still not run. Nor is one hidden behind another statement.
    assert!(db.plan("delete from refunds").await.unwrap().contains("ModifyTable"));
    assert!(db.plan("select 1; delete from refunds").await.is_err());
    assert!(db.plan("analyze delete from refunds").await.is_err(), "explain's old spelling doesn't get through");
    assert_eq!(refunds(&db, "refunds").await, before);

    // Where it went wrong is counted in the user's own statement.
    let e = db.plan("select * from nope where id = 1").await.unwrap_err();
    assert_eq!((e.message.as_str(), e.position), ("relation \"nope\" does not exist", Some(15)));
    // As pg_stat_statements keeps a statement, with its values left out.
    let generic = db.plan("select * from orders where customer_id = $1 and status = $2").await.unwrap();
    assert!(generic.contains("\"Relation Name\": \"orders\"") && generic.contains("$1"), "{generic}");
    assert!(db.plan("select $1::int; delete from refunds").await.is_err());
    // The session's own settings stay as they were: explain changed nothing there.
    assert_eq!(rows(&db, "show transaction_read_only").await[0][0].as_deref(), Some("off"));
}

#[tokio::test]
#[ignore = "needs the local test servers"]
async fn sql_server_plans_without_running() {
    let db = Database::open(MS, false, false).await.unwrap();
    let before = refunds(&db, "dbo.refunds").await;
    let plan = db.plan("select o.id, c.name from dbo.orders o join dbo.customers c on c.id = o.customer_id where o.status = N'refunded' order by o.total desc").await.unwrap();
    assert!(plan.contains("<ShowPlanXML") && plan.contains("<RelOp") && plan.trim_end().ends_with("</ShowPlanXML>"), "{plan}");
    assert!(db.plan("delete from dbo.refunds; select 1").await.unwrap().contains("StatementType=\"DELETE\""));
    assert_eq!(refunds(&db, "dbo.refunds").await, before);

    let e = db.plan("select * from dbo.nope").await.unwrap_err();
    assert!(e.message.contains("nope"), "{}", e.message);
    // After an error it still plans, and the other connections still answer.
    assert!(db.plan("select 1").await.unwrap().contains("<ShowPlanXML"));
    assert!(!db.schema().await.unwrap().tables.is_empty());

    // A plan longer than any value the app shows comes whole.
    let long = (0..400).map(|i| format!("select o.id, c.name from dbo.orders o join dbo.customers c on c.id = o.customer_id where o.id = {i}")).collect::<Vec<_>>().join(" union all ");
    let plan = db.plan(&long).await.unwrap();
    assert!(plan.len() > 400_000 && plan.trim_end().ends_with("</ShowPlanXML>"), "{} bytes", plan.len());
}
