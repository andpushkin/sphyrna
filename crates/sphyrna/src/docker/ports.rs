//! What containers publish with `-p` is published by this computer too: the machine asks its Docker,
//! through the same interface as everybody else, and opens the same ports here.
use sphyrna_machine::net::{Door, Doors};
use serde_json::Value;
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Result, Write};
use std::net::TcpListener;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn ask(socket: &Path, what: &str) -> Result<BufReader<UnixStream>> {
    let mut s = UnixStream::connect(socket)?;
    // HTTP 1.0 has no chunks: what follows the headers is the answer.
    write!(s, "GET {what} HTTP/1.0\r\nHost: docker\r\n\r\n")?;
    let mut r = BufReader::new(s);
    let mut l = String::new();
    while { l.clear(); r.read_line(&mut l)? > 2 } {}
    Ok(r)
}
fn published(list: &Value) -> BTreeSet<u16> {
    let ports = list.as_array().into_iter().flatten().filter_map(|c| c["Ports"].as_array()).flatten();
    ports.filter(|p| p["Type"] == "tcp").filter_map(|p| p["PublicPort"].as_u64()?.try_into().ok()).collect()
}

/// Goes on as long as the machine does. Only this computer can use the ports, unless `SPHYRNA_PUBLISH`
/// names another address, such as 0.0.0.0.
pub fn publish(socket: PathBuf, doors: Doors) {
    let address = std::env::var("SPHYRNA_PUBLISH").unwrap_or("127.0.0.1".into());
    std::thread::Builder::new().name("ports".into()).spawn(move || {
        let mut open = BTreeSet::new();
        let mut look = || -> Result<()> {
            let now = published(&serde_json::from_reader(ask(&socket, "/containers/json")?)?);
            for p in open.difference(&now) { doors.close(*p) }
            for p in now.difference(&open) {
                match TcpListener::bind((address.as_str(), *p)) { Ok(l) => doors.open(Door::Tcp(l), *p), Err(e) => eprintln!("sphyrna: port {p} is published in the machine only: {e}") }
            }
            open = now;
            Ok(())
        };
        loop {
            let mut follow = || -> Result<()> {
                let events = ask(&socket, "/events?filters=%7B%22type%22%3A%5B%22container%22%5D%2C%22event%22%3A%5B%22start%22%2C%22die%22%5D%7D")?;
                look()?;
                for l in events.lines() { if !l?.is_empty() { look()? } }
                Ok(())
            };
            let _ = follow();
            std::thread::sleep(Duration::from_millis(500));
        }
    }).expect("cannot start a thread");
}

#[test]
fn ports() {
    let v = serde_json::json!([{ "Ports": [{ "PrivatePort": 80, "PublicPort": 8080, "Type": "tcp" }, { "PrivatePort": 1, "Type": "tcp" }] }, { "Ports": [{ "PublicPort": 53, "Type": "udp" }] }, {}]);
    assert_eq!(published(&v), [8080].into());
}
