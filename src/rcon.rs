//! Commands whose answer matters, through the remote console of the game.
//! Only this machine can reach it.

use anyhow::{Context, Result, ensure};
use std::{
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

/// Where it listens inside the container.
pub const PORT: u16 = 25575;
const PATIENCE: Duration = Duration::from_secs(5);
/// The game does not read more.
const MOST_COMMAND: usize = 1446;
/// A longer answer comes in pieces of this size.
const PIECE: usize = 4096;
const MOST_ANSWER: usize = 4 << 20;
const LOGIN: i32 = 3;
const COMMAND: i32 = 2;
const NOTHING: i32 = 200;

pub struct Rcon {
    stream: TcpStream,
    last: i32,
}

impl Rcon {
    pub async fn connect(port: u16, password: &str) -> Result<Self> {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let stream = timeout(PATIENCE, TcpStream::connect(address)).await??;
        let mut rcon = Self { stream, last: 0 };
        let entered = async {
            let id = rcon.send(LOGIN, password).await?;
            let (answer, _) = rcon.read().await?;
            ensure!(answer == id, "the remote console did not accept the password");
            anyhow::Ok(())
        };
        timeout(PATIENCE, entered).await.context("the remote console does not answer")??;
        Ok(rcon)
    }

    /// Do a command and give back what it says.
    pub async fn ask(&mut self, command: &str) -> Result<String> {
        ensure!(command.len() <= MOST_COMMAND, "that command is too long");
        timeout(PATIENCE, self.exchange(command)).await.context("the remote console does not answer")?
    }

    async fn exchange(&mut self, command: &str) -> Result<String> {
        let id = self.send(COMMAND, command).await?;
        let (answer, mut said) = self.read().await?;
        ensure!(answer == id, "the remote console answered something else");
        if said.len() >= PIECE {
            // Nothing says which is the last piece, except the answer to
            // another question.
            let end = self.send(NOTHING, "").await?;
            loop {
                let (answer, more) = self.read().await?;
                if answer == end {
                    break;
                }
                said.extend(more);
                ensure!(said.len() <= MOST_ANSWER, "that answer is too long");
            }
        }
        Ok(clean(&String::from_utf8_lossy(&said)))
    }

    async fn send(&mut self, kind: i32, body: &str) -> Result<i32> {
        self.last = self.last % 1_000_000 + 1;
        let mut packet = Vec::with_capacity(body.len() + 14);
        packet.extend((body.len() as i32 + 10).to_le_bytes());
        packet.extend(self.last.to_le_bytes());
        packet.extend(kind.to_le_bytes());
        packet.extend(body.as_bytes());
        packet.extend([0, 0]);
        // All at once: the game does not put pieces together.
        self.stream.write_all(&packet).await?;
        Ok(self.last)
    }

    async fn read(&mut self) -> Result<(i32, Vec<u8>)> {
        let size = usize::try_from(self.stream.read_i32_le().await?)?;
        ensure!((10..=PIECE * 4 + 10).contains(&size), "that is not a remote console");
        let mut packet = vec![0; size];
        self.stream.read_exact(&mut packet).await?;
        let id = i32::from_le_bytes(packet[..4].try_into()?);
        Ok((id, packet[8..size - 2].to_vec()))
    }
}

/// Without the marks of color of the game.
fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            chars.next();
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn puts_long_answers_together() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let mut game = Rcon { stream: listener.accept().await.unwrap().0, last: 0 };
                tokio::spawn(async move {
                    while let Ok((id, body)) = game.read().await {
                        let (id, pieces) = match body.as_slice() {
                            b"bad" => (-1, vec![String::new()]),
                            b"long" => (id, vec!["a".repeat(PIECE), "§cb".to_owned()]),
                            b"" => (id, vec!["Unknown request c8".to_owned()]),
                            body => (id, vec![String::from_utf8_lossy(body).into_owned()]),
                        };
                        for piece in pieces {
                            game.last = id - 1;
                            game.send(0, &piece).await.unwrap();
                        }
                    }
                });
            }
        });
        assert!(Rcon::connect(port, "bad").await.is_err());
        let mut rcon = Rcon::connect(port, "good").await.unwrap();
        assert_eq!(rcon.ask("list").await.unwrap(), "list");
        assert_eq!(rcon.ask("long").await.unwrap(), format!("{}b", "a".repeat(PIECE)));
        assert_eq!(rcon.ask("again").await.unwrap(), "again");
    }
}
