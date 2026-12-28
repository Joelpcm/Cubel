//! The format of the files of the game, such as `level.dat`. Read only.

use anyhow::{Result, bail, ensure};
use serde_json::{Map, Value};
use std::io::Read;

const MOST: u64 = 64 << 20;
const DEPTH: usize = 128;

/// Read a file, compressed or not.
pub fn read(raw: &[u8]) -> Result<Value> {
    let mut data = Vec::new();
    if raw.starts_with(&[0x1f, 0x8b]) {
        flate2::read::GzDecoder::new(raw).take(MOST).read_to_end(&mut data)?;
    } else {
        data.extend_from_slice(raw);
    }
    let mut reader = Reader(&data);
    ensure!(reader.byte()? == 10, "it is not a file of the game");
    reader.text()?;
    reader.value(10, 0)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let Some((own, rest)) = self.0.split_at_checked(count) else { bail!("it is cut off") };
        self.0 = rest;
        Ok(own)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into()?)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn count(&mut self) -> Result<usize> {
        let count = usize::try_from(i32::from_be_bytes(self.array()?))?;
        // Each one takes a byte at least.
        ensure!(count <= self.0.len(), "it is cut off");
        Ok(count)
    }

    fn text(&mut self) -> Result<String> {
        let long = u16::from_be_bytes(self.array()?);
        Ok(String::from_utf8_lossy(self.take(long.into())?).into_owned())
    }

    fn value(&mut self, kind: u8, depth: usize) -> Result<Value> {
        ensure!(depth < DEPTH, "it is too deep");
        Ok(match kind {
            1 => (self.byte()? as i8).into(),
            2 => i16::from_be_bytes(self.array()?).into(),
            3 => i32::from_be_bytes(self.array()?).into(),
            4 => i64::from_be_bytes(self.array()?).into(),
            5 => f32::from_be_bytes(self.array()?).into(),
            6 => f64::from_be_bytes(self.array()?).into(),
            8 => self.text()?.into(),
            7 | 11 | 12 => {
                let inside = [1, 3, 4][[7, 11, 12].iter().position(|own| *own == kind).unwrap_or(0)];
                let count = self.count()?;
                (0..count).map(|_| self.value(inside, depth + 1)).collect::<Result<Vec<_>>>()?.into()
            }
            9 => {
                let inside = self.byte()?;
                let count = i32::from_be_bytes(self.array()?).max(0) as usize;
                ensure!(count == 0 || (inside != 0 && count <= self.0.len()), "it is cut off");
                (0..count).map(|_| self.value(inside, depth + 1)).collect::<Result<Vec<_>>>()?.into()
            }
            10 => {
                let mut all = Map::new();
                loop {
                    let kind = self.byte()?;
                    if kind == 0 {
                        return Ok(all.into());
                    }
                    let name = self.text()?;
                    all.insert(name, self.value(kind, depth + 1)?);
                }
            }
            _ => bail!("it has something unknown"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_has() {
        let raw = b"\x0a\0\0\x03\0\x01a\0\0\0\x05\x09\0\x01l\x06\0\0\0\x01\x3f\xf8\0\0\0\0\0\0\x08\0\x01s\0\x02hi\0";
        assert_eq!(read(raw).unwrap(), serde_json::json!({ "a": 5, "l": [1.5], "s": "hi" }));
        assert!(read(&raw[..20]).is_err());
        assert!(read(b"\x0a\0\0\x07\0\x01a\x7f\xff\xff\xff").is_err());
    }
}
