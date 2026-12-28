//! The question that the list of servers of the game asks.

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::Value;
use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

const PATIENCE: Duration = Duration::from_secs(5);
const MOST: usize = 1 << 20;

#[derive(Clone, Debug, Default)]
pub struct Answer {
    pub online: i32,
    pub most: i32,
    pub names: Vec<String>,
    pub version: String,
    pub protocol: i32,
    pub motd: String,
    pub favicon: String,
    pub milliseconds: i64,
}

#[derive(Deserialize)]
struct Status {
    #[serde(default)]
    description: Value,
    #[serde(default)]
    players: Players,
    #[serde(default)]
    version: Version,
    #[serde(default)]
    favicon: String,
}

#[derive(Default, Deserialize)]
struct Players {
    #[serde(default)]
    max: i32,
    #[serde(default)]
    online: i32,
    #[serde(default)]
    sample: Vec<Player>,
}

#[derive(Deserialize)]
struct Player {
    name: String,
}

#[derive(Default, Deserialize)]
struct Version {
    #[serde(default)]
    name: String,
    #[serde(default)]
    protocol: i32,
}

fn write_number(out: &mut Vec<u8>, mut number: u32) {
    while number >= 0x80 {
        out.push(number as u8 | 0x80);
        number >>= 7;
    }
    out.push(number as u8);
}

async fn read_number(stream: &mut TcpStream) -> Result<usize> {
    let mut number = 0;
    for place in 0..5 {
        let byte = stream.read_u8().await?;
        number |= usize::from(byte & 0x7f) << (place * 7);
        if byte < 0x80 {
            return Ok(number);
        }
    }
    anyhow::bail!("that number does not end")
}

/// Ask a server who is playing in it.
pub async fn ask(address: SocketAddr) -> Result<Answer> {
    timeout(PATIENCE, talk(address)).await.context("it does not answer")?
}

async fn talk(address: SocketAddr) -> Result<Answer> {
    let mut stream = TcpStream::connect(address).await?;
    let host = b"localhost";
    let mut hello = vec![0];
    write_number(&mut hello, u32::MAX);
    write_number(&mut hello, host.len() as u32);
    hello.extend(host);
    hello.extend(address.port().to_be_bytes());
    hello.push(1);
    let mut message = Vec::new();
    write_number(&mut message, hello.len() as u32);
    message.extend(hello);
    message.extend([1, 0]);
    let asked = Instant::now();
    stream.write_all(&message).await?;

    read_number(&mut stream).await?;
    ensure!(read_number(&mut stream).await? == 0, "it does not speak like a server");
    let size = read_number(&mut stream).await?;
    ensure!(size <= MOST, "its answer is too long");
    let mut raw = vec![0; size];
    stream.read_exact(&mut raw).await?;
    let milliseconds = asked.elapsed().as_millis() as i64;
    let status: Status = serde_json::from_slice(&raw)?;
    let mut motd = String::new();
    plain(&status.description, &mut motd);
    Ok(Answer {
        online: status.players.online,
        most: status.players.max,
        names: status.players.sample.into_iter().map(|player| player.name).collect(),
        version: status.version.name,
        protocol: status.version.protocol,
        motd,
        favicon: status.favicon,
        milliseconds,
    })
}

/// The words of a text of the game, without its style.
fn plain(value: &Value, out: &mut String) {
    match value {
        Value::String(text) => out.push_str(text),
        Value::Array(parts) => parts.iter().for_each(|part| plain(part, out)),
        Value::Object(parts) => {
            for part in ["text", "extra"].iter().filter_map(|name| parts.get(*name)) {
                plain(part, out);
            }
        }
        _ => {}
    }
}
