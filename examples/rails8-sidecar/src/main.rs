#![forbid(unsafe_code)]
use rails_solid_cable::{
    lease::AdvisoryLease,
    text::{clip_utf8, strip_pg_nul},
    wakeups::{Wake, Wakeups},
};
use std::{
    env,
    error::Error,
    io::{self, Read, Write},
    time::Duration,
};
use tokio_postgres::{Client, NoTls};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

async fn connect(url: &str) -> Result<Client> {
    let (client, connection) = tokio_postgres::connect(url, NoTls).await?;
    tokio::spawn(async move {
        if let Err(err) = connection.await {
            eprintln!("demo database connection failed: {err}");
        }
    });
    Ok(client)
}

// Disconnect deliberately. A commit in the gap sends a notification with no listener.
// The next snapshot must still observe it.
async fn check_wakeups(url: &str) -> Result<()> {
    let writer = connect(url).await?;
    writer
        .batch_execute("CREATE TEMP TABLE revisions (n int)")
        .await?;
    for revision in 1..=2 {
        writer
            .execute("INSERT INTO revisions VALUES ($1)", &[&revision])
            .await?;
        writer.batch_execute("NOTIFY rails2rust_changed").await?;
        let mut listener = Wakeups::listen(
            tokio_postgres::connect(url, NoTls).await?,
            "rails2rust_changed",
        )
        .await?;
        let observed: i32 = writer
            .query_one("SELECT max(n) FROM revisions", &[])
            .await?
            .get(0);
        assert_eq!(observed, revision);
        writer.batch_execute("NOTIFY rails2rust_changed").await?;
        assert_eq!(
            listener.wait(Duration::from_secs(2)).await?,
            Wake::Notification
        );
        assert_eq!(listener.wait(Duration::from_millis(25)).await?, Wake::Timer);
    }
    Ok(())
}

async fn check_lease(url: &str, mode: &str, key: &str) -> Result<()> {
    let session = tokio_postgres::connect(url, NoTls).await?;
    match (mode, AdvisoryLease::try_acquire(session, key).await?) {
        ("try", None) => println!("CONTENDED"),
        ("try", Some(lease)) => {
            lease.release().await?;
            println!("GRANTED");
        }
        ("hold-until-lost", Some(mut lease)) => {
            println!("LOCKED {}", lease.backend_pid());
            io::stdout().flush()?;
            let _err = lease.lost().await;
            println!("LOST");
        }
        ("hold-until-lost", None) => return Err("expected uncontended lease".into()),
        _ => return Err("expected lease try KEY or lease hold-until-lost KEY".into()),
    }
    Ok(())
}

async fn run() -> Result<()> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args == ["wakeups"] {
        return check_wakeups(&env::var("LAB_PRIMARY_URL")?).await;
    }
    if let [op, mode, key] = args.as_slice()
        && op == "lease"
    {
        return check_lease(&env::var("LAB_PRIMARY_URL")?, mode, key).await;
    }
    let mut body = Vec::new();
    io::stdin().take(1_048_577).read_to_end(&mut body)?;
    if body.len() > 1_048_576 {
        return Err("demo input exceeds 1 MiB".into());
    }
    match args.as_slice() {
        [op, id, timestamp] if op == "sign" => {
            let key = env::var("BRIDGE_HMAC_SECRET")?;
            println!(
                "{}",
                rails_bridge_hmac::sign(key.as_bytes(), "/events", timestamp.parse()?, id, &body)?
            );
        }
        [op] if op == "publish" => {
            let client = connect(&env::var("LAB_CABLE_URL")?).await?;
            let count = rails_solid_cable::publish(&client, Some("lab"), "events", &body).await?;
            assert_eq!(count, 1);
        }
        [op, max_bytes] if op == "sanitize" => {
            let text = std::str::from_utf8(&body)?;
            let clean = strip_pg_nul(text);
            io::stdout().write_all(clip_utf8(&clean, max_bytes.parse()?).as_bytes())?;
        }
        _ => {
            return Err(
                "expected publish, sign ID TIMESTAMP, sanitize MAX_BYTES, wakeups or lease MODE KEY"
                    .into(),
            );
        }
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(10), run()).await?
}
