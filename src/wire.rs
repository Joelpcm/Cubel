//! What a connection says first: Minecraft, a web page, or the header with
//! which another proxy tells who is behind it.

use anyhow::{Context, Result, bail, ensure};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::{
    pin::Pin,
    task::{Poll, ready},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf},
    net::TcpStream,
};

/// No packet before entering a server is longer.
const MOST_PACKET: usize = 1 << 21;
const MOST_HELLO: usize = 4096;
const MOST_HEAD: usize = 32 << 10;
const SIGNATURE: &[u8; 12] = b"\r\n\r\n\0\r\nQUIT\n";

pub fn write_number(out: &mut Vec<u8>, number: i32) {
    let mut number = number as u32;
    while number >= 0x80 {
        out.push(number as u8 | 0x80);
        number >>= 7;
    }
    out.push(number as u8);
}

/// A number and the bytes it takes, or nothing if it is not whole yet.
fn number(raw: &[u8]) -> Result<Option<(i32, usize)>> {
    let mut found = 0u32;
    for (place, byte) in raw.iter().take(5).enumerate() {
        found |= u32::from(byte & 0x7f) << (place * 7);
        if byte & 0x80 == 0 {
            return Ok(Some((found as i32, place + 1)));
        }
    }
    ensure!(raw.len() < 5, "that number does not end");
    Ok(None)
}

/// Reads the parts of a packet.
pub struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn number(&mut self) -> Result<i32> {
        let (found, size) = number(self.0)?.context("the packet is short")?;
        self.0 = &self.0[size..];
        Ok(found)
    }

    pub fn bytes(&mut self, size: usize) -> Result<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(size).context("the packet is short")?;
        self.0 = rest;
        Ok(taken)
    }

    pub fn text(&mut self, most: usize) -> Result<&'a str> {
        let size = usize::try_from(self.number()?)?;
        ensure!(size <= most, "that text is too long");
        Ok(std::str::from_utf8(self.bytes(size)?)?)
    }
}

pub fn write_text(out: &mut Vec<u8>, text: &str) {
    write_number(out, text.len() as i32);
    out.extend(text.as_bytes());
}

/// A packet with its length in front.
pub fn packet(id: i32, body: &[u8]) -> Vec<u8> {
    let mut whole = Vec::new();
    write_number(&mut whole, id);
    whole.extend(body);
    let mut out = Vec::new();
    write_number(&mut out, whole.len() as i32);
    out.extend(whole);
    out
}

pub fn text_packet(id: i32, text: &str) -> Vec<u8> {
    let mut body = Vec::new();
    write_text(&mut body, text);
    packet(id, &body)
}

/// The first packet of a game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hello {
    pub protocol: i32,
    /// As it came, maybe with marks of Forge after the name.
    pub host: String,
    pub port: u16,
    /// 1 asks who is there; 2 and 3 want to play.
    pub next: i32,
}

impl Hello {
    pub fn read(body: &[u8]) -> Result<Self> {
        let mut body = Reader(body);
        ensure!(body.number()? == 0, "that is not a game");
        let (protocol, host) = (body.number()?, body.text(1024)?.to_owned());
        let port = u16::from_be_bytes(body.bytes(2)?.try_into()?);
        let next = body.number()?;
        ensure!((1..=3).contains(&next), "that is not a game");
        Ok(Self { protocol, host, port, next })
    }

    pub fn name(&self) -> &str {
        self.host.split('\0').next().unwrap_or_default()
    }

    /// The same with another name. Only the marks of Forge stay, and what
    /// Geyser says of a player, encrypted with the key of the server: what
    /// other proxies add there would let anybody say who they are.
    pub fn rename(&mut self, name: &str) {
        let marks: Vec<&str> = self
            .host
            .split('\0')
            .skip(1)
            .filter(|part| ["FML", "FORGE"].iter().any(|own| part.starts_with(own)))
            .collect();
        let player = self.host.split('\0').skip(1).find(|part| part.starts_with(FLOODGATE)).map(str::to_owned);
        self.host = if marks.is_empty() { name.to_owned() } else { format!("{name}\0{}\0", marks.join("\0")) };
        if let Some(player) = player {
            self.host = format!("{}\0{player}", self.host.trim_end_matches('\0'));
        }
    }

    pub fn write(&self) -> Vec<u8> {
        let mut body = Vec::new();
        write_number(&mut body, self.protocol);
        write_text(&mut body, &self.host);
        body.extend(self.port.to_be_bytes());
        write_number(&mut body, self.next);
        packet(0, &body)
    }
}

/// How what Geyser says of a player begins.
const FLOODGATE: &str = "^Floodgate^";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Game,
    Page,
    /// A web page through HTTPS.
    Secure,
}

/// A connection whose first bytes can be looked at before passing them on.
pub struct Client<S = TcpStream> {
    stream: S,
    seen: Vec<u8>,
}

impl<S: AsyncRead + Unpin> Client<S> {
    pub fn new(stream: S) -> Self {
        Self { stream, seen: Vec::new() }
    }

    async fn more(&mut self) -> Result<()> {
        ensure!(self.stream.read_buf(&mut self.seen).await? > 0, "it left");
        Ok(())
    }

    async fn fill(&mut self, size: usize) -> Result<()> {
        while self.seen.len() < size {
            self.more().await?;
        }
        Ok(())
    }

    /// The bytes that were read and not used, and the connection.
    pub fn split(self) -> (Vec<u8>, S) {
        (self.seen, self.stream)
    }

    pub fn stream(&mut self) -> &mut S {
        &mut self.stream
    }

    pub async fn kind(&mut self) -> Result<Kind> {
        self.fill(2).await?;
        match self.seen[..2] {
            // The length of a packet and then a zero, or two letters of GET.
            [first, second] if first.is_ascii_uppercase() && second.is_ascii_uppercase() => Ok(Kind::Page),
            // Of TLS: a packet would have its zero there.
            [0x16, 3] => Ok(Kind::Secure),
            [first, 0] if first < 0x80 => Ok(Kind::Game),
            [first, _] if first >= 0x80 => Ok(Kind::Game),
            _ => bail!("it speaks something else"),
        }
    }

    /// Take a whole packet. It can be left halfway without losing anything.
    pub async fn packet(&mut self) -> Result<Vec<u8>> {
        self.packet_up_to(MOST_PACKET).await
    }

    pub async fn hello(&mut self) -> Result<Hello> {
        Hello::read(&self.packet_up_to(MOST_HELLO).await?)
    }

    async fn packet_up_to(&mut self, most: usize) -> Result<Vec<u8>> {
        loop {
            if let Some((size, start)) = number(&self.seen)? {
                let size = usize::try_from(size)?;
                ensure!((1..=most).contains(&size), "that packet is too long");
                if self.seen.len() >= start + size {
                    let body = self.seen[start..start + size].to_vec();
                    self.seen.drain(..start + size);
                    return Ok(body);
                }
            }
            self.more().await?;
        }
    }

    /// Take the head of a request for a web page.
    pub async fn head(&mut self) -> Result<Vec<u8>> {
        let mut looked = 0;
        loop {
            let from = usize::saturating_sub(looked, 3);
            if let Some(end) = self.seen[from..].windows(4).position(|four| four == b"\r\n\r\n") {
                return Ok(self.seen.drain(..from + end + 4).collect());
            }
            looked = self.seen.len();
            ensure!(looked <= MOST_HEAD, "that request is too long");
            self.more().await?;
        }
    }

    /// Put back what was taken.
    pub fn untake(&mut self, bytes: Vec<u8>) {
        self.seen.splice(..0, bytes);
    }

    /// Take the PROXY header, which says who is behind another proxy.
    pub async fn origin(&mut self) -> Result<Option<SocketAddr>> {
        self.fill(6).await?;
        if self.seen.starts_with(b"PROXY ") {
            let end = loop {
                if let Some(end) = self.seen.windows(2).position(|two| two == b"\r\n") {
                    break end;
                }
                ensure!(self.seen.len() < 108, "that PROXY header does not end");
                self.more().await?;
            };
            let line: Vec<u8> = self.seen.drain(..end + 2).collect();
            return origin_in_words(std::str::from_utf8(&line)?);
        }
        self.fill(16).await?;
        ensure!(self.seen.starts_with(SIGNATURE), "the PROXY header is missing");
        let size = 16 + usize::from(u16::from_be_bytes([self.seen[14], self.seen[15]]));
        self.fill(size).await?;
        let header: Vec<u8> = self.seen.drain(..size).collect();
        origin_in_bytes(&header)
    }
}

/// `PROXY TCP4 1.2.3.4 5.6.7.8 1000 25565`
fn origin_in_words(line: &str) -> Result<Option<SocketAddr>> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    match parts[..] {
        ["PROXY", "TCP4" | "TCP6", from, _, port, _] => Ok(Some(SocketAddr::new(from.parse()?, port.parse()?))),
        ["PROXY", "UNKNOWN", ..] => Ok(None),
        _ => bail!("that PROXY header is not valid"),
    }
}

fn origin_in_bytes(header: &[u8]) -> Result<Option<SocketAddr>> {
    let mut rest = Reader(&header[12..]);
    let &[version, family] = rest.bytes(2)? else { bail!("short") };
    rest.bytes(2)?;
    ensure!(version >> 4 == 2, "that version of the PROXY header is not known");
    // A connection of the other proxy itself, such as to see if this answers.
    if version & 0xf == 0 {
        return Ok(None);
    }
    let address: IpAddr = match family >> 4 {
        1 => {
            let address: [u8; 4] = rest.bytes(4)?.try_into()?;
            rest.bytes(4)?;
            Ipv4Addr::from(address).into()
        }
        2 => {
            let address: [u8; 16] = rest.bytes(16)?.try_into()?;
            rest.bytes(16)?;
            Ipv6Addr::from(address).into()
        }
        _ => return Ok(None),
    };
    let port = u16::from_be_bytes(rest.bytes(2)?.try_into()?);
    Ok(Some(SocketAddr::new(address, port)))
}

/// Say who is behind this proxy, or that it is the panel itself.
pub fn proxy_header(from: Option<SocketAddr>, to: SocketAddr) -> Vec<u8> {
    let mut out = SIGNATURE.to_vec();
    let Some(from) = from else {
        out.extend([0x20, 0, 0, 0]);
        return out;
    };
    out.push(0x21);
    match (from.ip().to_canonical(), to.ip().to_canonical()) {
        (IpAddr::V4(own), IpAddr::V4(other)) => {
            out.extend([0x11, 0, 12]);
            out.extend(own.octets());
            out.extend(other.octets());
        }
        (own, other) => {
            let six = |address: IpAddr| match address {
                IpAddr::V4(address) => address.to_ipv6_mapped().octets(),
                IpAddr::V6(address) => address.octets(),
            };
            out.extend([0x21, 0, 36]);
            out.extend(six(own));
            out.extend(six(other));
        }
    }
    out.extend(from.port().to_be_bytes());
    out.extend(to.port().to_be_bytes());
    out
}

impl<S: AsyncRead + Unpin> AsyncRead for Client<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.seen.is_empty() {
            return Pin::new(&mut self.stream).poll_read(cx, buffer);
        }
        let size = self.seen.len().min(buffer.remaining());
        buffer.put_slice(&self.seen[..size]);
        self.seen.drain(..size);
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Client<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Poll::Ready(ready!(Pin::new(&mut self.stream).poll_write(cx, bytes)))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hello_only_keeps_the_marks_of_forge() {
        let mut hello = Hello { protocol: 767, host: "play.lan\0FML3\0".into(), port: 25565, next: 2 };
        assert_eq!(hello.name(), "play.lan");
        hello.rename("localhost");
        assert_eq!(hello.host, "localhost\0FML3\0");
        let raw = hello.write();
        assert_eq!(Hello::read(&raw[1..]).unwrap(), hello);
        hello.host = "play.lan\x001.2.3.4\x00uuid of somebody else".into();
        hello.rename("localhost");
        assert_eq!(hello.host, "localhost");
        // What Geyser says of a Bedrock player, which Floodgate checks with its key.
        hello.host = "play.lan\0^Floodgate^>secret".into();
        hello.rename("localhost");
        assert_eq!(hello.host, "localhost\0^Floodgate^>secret");
        assert!(Hello::read(&raw[1..6]).is_err());
    }

    #[test]
    fn tells_and_understands_who_is_behind() {
        let to: SocketAddr = "127.0.0.1:25565".parse().unwrap();
        for from in ["203.0.113.7:4000", "[2001:db8::1]:4000"] {
            let from: SocketAddr = from.parse().unwrap();
            assert_eq!(origin_in_bytes(&proxy_header(Some(from), to)).unwrap(), Some(from));
        }
        assert_eq!(origin_in_bytes(&proxy_header(None, to)).unwrap(), None);
        let line = "PROXY TCP4 203.0.113.7 10.0.0.1 4000 25565\r\n";
        assert_eq!(origin_in_words(line).unwrap(), Some("203.0.113.7:4000".parse().unwrap()));
        assert!(origin_in_words("PROXY TCP4 joel 10.0.0.1 4000 25565\r\n").is_err());
    }

    #[test]
    fn numbers_have_an_end() {
        assert_eq!(number(&[0xff]).unwrap(), None);
        assert_eq!(number(&[0xff, 0xff, 0xff, 0xff, 0x0f]).unwrap(), Some((-1, 5)));
        assert!(number(&[0xff; 6]).is_err());
    }
}
