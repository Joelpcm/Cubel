//! The faces of the players, cut from their skins. They come from the services
//! of the game, in the background, and stay in memory.

use crate::players::{is_bedrock, is_name};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{DynamicImage, GenericImageView, ImageFormat, ImageReader, Limits, Rgba, RgbaImage, imageops};
use parking_lot::Mutex;
use reqwest::{Client, Url};
use serde_json::Value;
use std::{
    collections::HashMap,
    io::Cursor,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;

const FRESH: Duration = Duration::from_secs(6 * 3600);
const TRY_AGAIN: Duration = Duration::from_secs(600);
const MOST_KEPT: usize = 2000;
const MOST_BYTES: usize = 1 << 20;

#[derive(Default)]
struct Face {
    png: Vec<u8>,
    until: Option<Instant>,
    loading: bool,
}

pub struct Faces {
    client: Client,
    places: Semaphore,
    known: Mutex<HashMap<String, Face>>,
}

/// Read an image that somebody else made, without believing its size.
pub fn read_image(raw: &[u8], most: u32) -> Result<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(raw)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(most);
    limits.max_image_height = Some(most);
    limits.max_alloc = Some(256 << 20);
    reader.limits(limits);
    Ok(reader.decode()?)
}

pub fn write_png(image: &RgbaImage) -> Result<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png)?;
    Ok(out.into_inner())
}

impl Faces {
    pub fn new() -> Result<Arc<Self>> {
        let client = Client::builder()
            .user_agent(concat!("Cubel/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(10))
            .https_only(true)
            .build()?;
        Ok(Arc::new(Self { client, places: Semaphore::new(4), known: Mutex::default() }))
    }

    /// The face of a player as a small PNG. Empty if it is not known yet: then
    /// it is looked for.
    pub fn get(self: &Arc<Self>, name: &str, uuid: &str) -> Vec<u8> {
        let mut known = self.known.lock();
        if known.len() >= MOST_KEPT && !known.contains_key(uuid) {
            known.retain(|_, face| face.loading);
        }
        let face = known.entry(uuid.to_owned()).or_default();
        if !face.loading && face.until.is_none_or(|until| until < Instant::now()) {
            face.loading = true;
            let (faces, name, uuid) = (self.clone(), name.to_owned(), uuid.to_owned());
            tokio::spawn(async move {
                let found = faces.look_for(&name, &uuid).await;
                let mut known = faces.known.lock();
                let face = known.entry(uuid).or_default();
                face.loading = false;
                face.until = Some(Instant::now() + if found.is_ok() { FRESH } else { TRY_AGAIN });
                match found {
                    Ok(png) => face.png = png,
                    Err(error) => tracing::debug!("the face of {name}: {error:#}"),
                }
            });
        }
        face.png.clone()
    }

    async fn look_for(&self, name: &str, uuid: &str) -> Result<Vec<u8>> {
        let _place = self.places.acquire().await?;
        let skin = self.skin(name, uuid).await?;
        let mut skin = Url::parse(&skin)?;
        // Another service says it: only follow it to the one of the game.
        ensure!(skin.host_str() == Some("textures.minecraft.net"), "that skin is somewhere else");
        let _ = skin.set_scheme("https");
        cut(&self.get_bytes(skin.as_str()).await?)
    }

    async fn skin(&self, name: &str, uuid: &str) -> Result<String> {
        let mut id = uuid.replace('-', "");
        ensure!(id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()), "that is not a player");
        if is_bedrock(uuid) {
            let xuid = u64::from_str_radix(&id[16..], 16)?;
            let skin = self.json(&format!("https://api.geysermc.org/v2/skin/{xuid}")).await?;
            let texture = skin["texture_id"].as_str().filter(|id| id.bytes().all(|byte| byte.is_ascii_hexdigit()));
            return Ok(format!("https://textures.minecraft.net/texture/{}", texture.context("without skin")?));
        }
        if id.as_bytes()[12] != b'4' {
            // Servers that do not check accounts invent it: look for the name.
            ensure!(is_name(name), "without skin");
            let account = self.json(&format!("https://api.mojang.com/users/profiles/minecraft/{name}")).await?;
            id = account["id"].as_str().filter(|id| id.len() == 32).context("without account")?.to_owned();
        }
        let profile = self.json(&format!("https://sessionserver.mojang.com/session/minecraft/profile/{id}")).await?;
        for property in profile["properties"].as_array().into_iter().flatten() {
            if property["name"] == "textures" {
                let raw = STANDARD.decode(property["value"].as_str().unwrap_or_default())?;
                let textures: Value = serde_json::from_slice(&raw)?;
                if let Some(url) = textures["textures"]["SKIN"]["url"].as_str() {
                    return Ok(url.to_owned());
                }
            }
        }
        bail!("without skin")
    }

    async fn get_bytes(&self, url: &str) -> Result<Vec<u8>> {
        let mut answer = self.client.get(url).send().await?.error_for_status()?;
        let mut raw = Vec::new();
        while let Some(chunk) = answer.chunk().await? {
            raw.extend_from_slice(&chunk);
            ensure!(raw.len() <= MOST_BYTES, "that is too long");
        }
        Ok(raw)
    }

    async fn json(&self, url: &str) -> Result<Value> {
        Ok(serde_json::from_slice(&self.get_bytes(url).await?)?)
    }
}

/// Cut the face of a skin, and the hat over it.
fn cut(skin: &[u8]) -> Result<Vec<u8>> {
    let skin = read_image(skin, 1024)?;
    let (width, height) = skin.dimensions();
    // 64x64, 64x32 in the oldest ones, or more in Bedrock.
    ensure!(width >= 64 && width % 64 == 0 && height >= width / 2, "that is not a skin");
    let side = width / 8;
    let mut face = skin.crop_imm(side, side, side, side).to_rgba8();
    let hat = skin.crop_imm(5 * side, side, side, side).to_rgba8();
    // The oldest ones have no transparency, and the game does not show it.
    if height >= width || hat.pixels().any(|Rgba([_, _, _, alpha])| *alpha < 255) {
        imageops::overlay(&mut face, &hat, 0, 0);
    }
    write_png(&face)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hat_goes_over_the_face() {
        let mut skin = RgbaImage::new(64, 64);
        for (x, y, pixel) in skin.enumerate_pixels_mut() {
            *pixel = match (x, y) {
                (8..16, 8..16) => Rgba([200, 150, 100, 255]),
                (40..44, 8..16) => Rgba([0, 0, 255, 255]),
                _ => Rgba([0; 4]),
            };
        }
        let face = read_image(&cut(&write_png(&skin).unwrap()).unwrap(), 64).unwrap();
        assert_eq!(face.dimensions(), (8, 8));
        assert_eq!((face.get_pixel(0, 0), face.get_pixel(7, 7)), (Rgba([0, 0, 255, 255]), Rgba([200, 150, 100, 255])));
        assert!(cut(&write_png(&RgbaImage::new(10, 10)).unwrap()).is_err() && cut(b"GIF89a").is_err());
        assert!(read_image(&write_png(&RgbaImage::new(65, 65)).unwrap(), 64).is_err());
    }
}
