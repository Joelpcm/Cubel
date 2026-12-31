//! Whether the router lets players through. Nobody can look inside a router,
//! so it is worked out: the panel visits itself at the address of the house.

use crate::{
    crypto,
    wire::{Client, Hello, Reader},
};
use anyhow::Result;
use futures_util::future::join_all;
use parking_lot::Mutex;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tokio::{io::AsyncWriteExt, net::TcpStream, time::timeout};

const PATIENCE: Duration = Duration::from_secs(3);
/// Rules hardly ever change, but whoever adds one wants to see it.
const TRUST_OPEN: Duration = Duration::from_secs(600);
const TRUST_CLOSED: Duration = Duration::from_secs(45);

pub struct Way {
    /// The name that the panel asks for, to know that it is itself who answers.
    word: String,
    seen: Mutex<HashMap<u16, (Instant, Option<bool>)>>,
    looking: tokio::sync::Mutex<()>,
}

/// A port where players come in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Door {
    /// Of the proxy, which knows the word.
    Proxy(u16),
    /// Of a server that is on.
    Server(u16),
}

impl Door {
    fn port(self) -> u16 {
        match self {
            Self::Proxy(port) | Self::Server(port) => port,
        }
    }
}

impl Default for Way {
    fn default() -> Self {
        Self { word: format!("cubel-{}", crypto::new_id()), seen: Mutex::default(), looking: Default::default() }
    }
}

impl Way {
    /// What to answer to the panel itself.
    pub fn answer(&self, hello: &Hello) -> Option<&str> {
        (hello.next == 1 && hello.name() == self.word).then_some(&self.word)
    }

    /// Nothing if something else answers, such as the router itself.
    async fn visit(&self, house: &str, door: Door) -> Option<bool> {
        let Ok(Ok(mut stream)) = timeout(PATIENCE, TcpStream::connect((house, door.port()))).await else {
            return Some(false);
        };
        let host = if matches!(door, Door::Proxy(_)) { &self.word } else { house };
        let hello = Hello { protocol: 767, host: host.to_owned(), port: door.port(), next: 1 };
        let asked = async {
            stream.write_all(&hello.write()).await?;
            stream.write_all(&[1, 0]).await?;
            let body = Client::new(stream).packet().await?;
            let mut body = Reader(&body);
            let game = body.number()? == 0;
            let said = body.text(1 << 20)?;
            Result::<bool>::Ok(game && (matches!(door, Door::Server(_)) || said == self.word))
        };
        matches!(timeout(PATIENCE, asked).await, Ok(Ok(true))).then_some(true)
    }

    /// Try those that are not known. One look at a time.
    pub async fn look(&self, house: &str, doors: &[Door]) {
        if house.is_empty() {
            return;
        }
        let _looking = self.looking.lock().await;
        let old = |door: &&Door| {
            self.seen
                .lock()
                .get(&door.port())
                .is_none_or(|(at, open)| at.elapsed() > if *open == Some(true) { TRUST_OPEN } else { TRUST_CLOSED })
        };
        let new: Vec<Door> = doors.iter().filter(old).copied().collect();
        let found = join_all(new.iter().map(|door| self.visit(house, *door))).await;
        let now = Instant::now();
        self.seen.lock().extend(new.iter().map(|door| door.port()).zip(found.into_iter().map(|open| (now, open))));
    }

    /// The ports that the router lets through and those that it does not. A
    /// closed one only means something if other one did answer: many routers
    /// do not let anybody visit their own house.
    pub fn known(&self, doors: &[Door]) -> (Vec<u16>, Vec<u16>) {
        let seen = self.seen.lock();
        let with = |wanted: bool| {
            let ports = doors.iter().map(|door| door.port());
            ports.filter(|port| seen.get(port).is_some_and(|(_, open)| *open == Some(wanted))).collect()
        };
        let works = seen.values().any(|(_, open)| *open == Some(true));
        (with(true), if works { with(false) } else { Vec::new() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::text_packet;
    use tokio::net::TcpListener;

    /// Something that answers that to whoever comes.
    async fn answers(what: &str) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (port, what) = (listener.local_addr().unwrap().port(), text_packet(0, what));
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                stream.write_all(&what).await.unwrap();
                tokio::spawn(async move {
                    tokio::time::sleep(PATIENCE).await;
                    drop(stream);
                });
            }
        });
        port
    }

    #[tokio::test]
    async fn a_closed_port_needs_an_open_one_to_compare_with() {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let way = Way::default();
        let (own, other, server) = (answers(&way.word).await, answers("another").await, answers("{}").await);
        let mut doors = vec![Door::Server(closed), Door::Proxy(other)];
        way.look("", &doors).await;
        assert!(way.seen.lock().is_empty());
        way.look("127.0.0.1", &doors).await;
        assert_eq!(way.known(&doors), (vec![], vec![]));
        doors.extend([Door::Proxy(own), Door::Server(server)]);
        way.look("127.0.0.1", &doors).await;
        assert_eq!(way.known(&doors), (vec![own, server], vec![closed]));
        assert_eq!(way.known(&[]), (vec![], vec![]));
    }
}
