use crate::instance;
use crate::paths::Dirs;
use anyhow::Result;
use serde::Serialize;
use sha2::{Digest, Sha256};

const THUMB_MAX_W: u32 = 480;
const THUMB_MAX_BYTES: u64 = 64 * 1024 * 1024;
const THUMB_CACHE_MAX_BYTES: u64 = 4 * 1024 * 1024;
const THUMB_MAX_DIM: u32 = 16_384;
const THUMB_CONCURRENCY: usize = 2;

fn with_decode_slot<T>(f: impl FnOnce() -> T) -> T {
    use std::sync::{Condvar, Mutex, OnceLock};
    static GATE: OnceLock<(Mutex<usize>, Condvar)> = OnceLock::new();
    let (lock, cv) = GATE.get_or_init(|| (Mutex::new(0), Condvar::new()));
    let mut active = lock.lock().unwrap_or_else(|e| e.into_inner());
    while *active >= THUMB_CONCURRENCY {
        active = cv.wait(active).unwrap_or_else(|e| e.into_inner());
    }
    *active += 1;
    drop(active);
    struct Guard<'a>(&'a Mutex<usize>, &'a Condvar);
    impl Drop for Guard<'_> {
        fn drop(&mut self) {
            let mut active = self.0.lock().unwrap_or_else(|e| e.into_inner());
            *active -= 1;
            self.1.notify_one();
        }
    }
    let _guard = Guard(lock, cv);
    f()
}

#[derive(Serialize, Clone, Debug)]
pub struct Shot {
    pub instance_id: String,
    pub instance_name: String,
    pub file: String,
    pub modified: u64,
    pub size: u64,
}

pub async fn list(dirs: &Dirs) -> Result<Vec<Shot>> {
    let instances = instance::list(dirs).await?;
    let dirs = dirs.clone();
    tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        for inst in instances {
            let dir = instance::game_dir(&dirs, &inst.id).join("screenshots");
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !is_image(&name) {
                    continue;
                }
                let Ok(m) = entry.metadata() else { continue };
                let modified = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
                out.push(Shot {
                    instance_id: inst.id.clone(),
                    instance_name: inst.name.clone(),
                    file: name,
                    modified,
                    size: m.len(),
                });
            }
        }
        out.sort_by_key(|x| std::cmp::Reverse(x.modified));
        out
    })
    .await
    .map_err(anyhow::Error::from)
}

pub fn is_image(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    crate::paths::file_name_ok(name) && (l.ends_with(".png") || l.ends_with(".webp") || l.ends_with(".jpg"))
}

/// Resolve a screenshot to an on-disk path, rejecting anything that is not a plain file name.
pub fn path_of(dirs: &Dirs, instance_id: &str, file: &str) -> Result<std::path::PathBuf> {
    if !crate::paths::valid_id(instance_id) || !is_image(file) {
        anyhow::bail!("bad screenshot reference");
    }
    Ok(instance::game_dir(dirs, instance_id).join("screenshots").join(file))
}

fn content_type(file: &str) -> &'static str {
    let l = file.to_ascii_lowercase();
    if l.ends_with(".png") { "image/png" } else if l.ends_with(".webp") { "image/webp" } else { "image/jpeg" }
}

fn read_regular_bounded(path: &std::path::Path, max: u64) -> Result<(Vec<u8>, std::fs::Metadata)> {
    if path.parent().is_some_and(|p| !std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_dir())) {
        anyhow::bail!("screenshot parent is not a real directory");
    }
    let sym = std::fs::symlink_metadata(path)?;
    if !sym.file_type().is_file() || sym.len() > max {
        anyhow::bail!("screenshot rejected");
    }
    let mut f = std::fs::File::open(path)?;
    let meta = f.metadata()?;
    if !meta.file_type().is_file() || meta.len() > max {
        anyhow::bail!("screenshot rejected");
    }
    let mut buf = Vec::with_capacity(meta.len().min(max) as usize);
    use std::io::Read;
    f.by_ref().take(max + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > max {
        anyhow::bail!("screenshot too large");
    }
    Ok((buf, meta))
}

fn valid_cached_thumb(bytes: &[u8]) -> bool {
    let mut dec = png::Decoder::new_with_limits(std::io::Cursor::new(bytes), png::Limits { bytes: THUMB_CACHE_MAX_BYTES as usize });
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let Ok(mut reader) = dec.read_info() else { return false };
    let (w, h) = (reader.info().width, reader.info().height);
    if w == 0 || h == 0 || w > THUMB_MAX_W || h > THUMB_MAX_W {
        return false;
    }
    let Some(len) = reader.output_buffer_size() else { return false };
    if len > THUMB_CACHE_MAX_BYTES as usize {
        return false;
    }
    let mut buf = vec![0u8; len];
    reader.next_frame(&mut buf).is_ok()
}

/// Small cached PNG thumbnail for the screenshot grid so scrolling never decodes full-res PNGs.
pub fn thumbnail(dirs: &Dirs, instance_id: &str, file: &str) -> Result<(Vec<u8>, &'static str)> {
    let src = path_of(dirs, instance_id, file)?;
    let ct = content_type(file);
    let meta = std::fs::symlink_metadata(&src)?;
    if !meta.file_type().is_file() || meta.len() > THUMB_MAX_BYTES {
        anyhow::bail!("screenshot rejected");
    }
    if ct != "image/png" {
        let (raw, _) = with_decode_slot(|| read_regular_bounded(&src, THUMB_MAX_BYTES))?;
        return Ok((raw, ct));
    }
    let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    let key = hex::encode(Sha256::digest(format!("{instance_id}\0{file}\0{modified}\0{}", meta.len())));
    let cache_dir = dirs.cache().join("thumbs");
    let cached = cache_dir.join(format!("{key}.png"));
    let bytes = with_decode_slot(|| -> Result<Vec<u8>> {
        if let Ok((bytes, _)) = read_regular_bounded(&cached, THUMB_CACHE_MAX_BYTES) {
            if valid_cached_thumb(&bytes) {
                return Ok(bytes);
            }
            let _ = std::fs::remove_file(&cached);
        }
        let (raw, _) = read_regular_bounded(&src, THUMB_MAX_BYTES)?;
        match downscale_png(&raw)? {
            Some(small) => {
                if std::fs::create_dir_all(&cache_dir).is_ok()
                    && std::fs::symlink_metadata(&cache_dir).is_ok_and(|m| m.file_type().is_dir())
                {
                    let tmp = cache_dir.join(format!("{key}.{}.tmp", uuid::Uuid::new_v4()));
                    if std::fs::write(&tmp, &small).is_ok() && std::fs::rename(&tmp, &cached).is_err() {
                        let _ = std::fs::remove_file(&tmp);
                    }
                }
                Ok(small)
            }
            None => Ok(raw),
        }
    })?;
    Ok((bytes, "image/png"))
}

fn downscale_png(raw: &[u8]) -> Result<Option<Vec<u8>>> {
    let mut dec = png::Decoder::new_with_limits(std::io::Cursor::new(raw), png::Limits { bytes: THUMB_MAX_BYTES as usize });
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info()?;
    let info = reader.info();
    let (w, h) = (info.width, info.height);
    if w == 0 || h == 0 || w > THUMB_MAX_DIM || h > THUMB_MAX_DIM {
        anyhow::bail!("png dimensions out of bounds");
    }
    let buf_len = reader.output_buffer_size().ok_or_else(|| anyhow::anyhow!("png too large"))?;
    if buf_len > THUMB_MAX_BYTES as usize {
        anyhow::bail!("png frame exceeds limit");
    }
    let mut buf = vec![0u8; buf_len];
    let frame = reader.next_frame(&mut buf)?;
    if w <= THUMB_MAX_W && h <= THUMB_MAX_W {
        return Ok(None);
    }
    let pixels = &buf[..frame.buffer_size()];
    let bpp = match frame.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        _ => anyhow::bail!("unsupported png color type"),
    };
    let (tw, th) = if w >= h {
        (THUMB_MAX_W, ((u64::from(h) * u64::from(THUMB_MAX_W)) / u64::from(w)).max(1) as u32)
    } else {
        (((u64::from(w) * u64::from(THUMB_MAX_W)) / u64::from(h)).max(1) as u32, THUMB_MAX_W)
    };
    let mut rgb = Vec::with_capacity((tw as usize) * (th as usize) * 3);
    let stride = (w as usize) * bpp;
    for y in 0..th as usize {
        let sy0 = (y * h as usize) / th as usize;
        let sy1 = (((y + 1) * h as usize) / th as usize).max(sy0 + 1).min(h as usize);
        for x in 0..tw as usize {
            let sx0 = (x * w as usize) / tw as usize;
            let sx1 = (((x + 1) * w as usize) / tw as usize).max(sx0 + 1).min(w as usize);
            let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
            for sy in sy0..sy1 {
                let row = &pixels[sy * stride..];
                for sx in sx0..sx1 {
                    let p = sx * bpp;
                    if bpp >= 3 {
                        r += u32::from(row[p]);
                        g += u32::from(row[p + 1]);
                        b += u32::from(row[p + 2]);
                    } else {
                        let v = u32::from(row[p]);
                        r += v;
                        g += v;
                        b += v;
                    }
                    n += 1;
                }
            }
            rgb.push((r / n) as u8);
            rgb.push((g / n) as u8);
            rgb.push((b / n) as u8);
        }
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, tw, th);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        enc.write_header()?.write_image_data(&rgb)?;
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(is_image("2026-10-28_10.00.00.png"));
        assert!(!is_image("../x.png"));
        assert!(!is_image("a/b.png"));
        assert!(!is_image("x.exe"));
    }

    #[tokio::test]
    async fn list_returns_renamed_instance_name() {
        let tmp = std::env::temp_dir().join(format!("gn-shots-{}", uuid::Uuid::new_v4()));
        let dirs = Dirs::new(&tmp);
        let inst = instance::create(&dirs, "Original Pack", "1.21.1", instance::Loader::Fabric, None, None).await.unwrap();
        let shot_dir = instance::game_dir(&dirs, &inst.id).join("screenshots");
        tokio::fs::create_dir_all(&shot_dir).await.unwrap();
        tokio::fs::write(shot_dir.join("2026-11-27_10.00.00.png"), b"\x89PNG\r\n\x1a\n").await.unwrap();
        instance::rename(&dirs, &inst.id, "Neuer Packname").await.unwrap();

        let shots = list(&dirs).await.unwrap();
        assert_eq!(shots.len(), 1);
        let json = serde_json::to_value(&shots[0]).unwrap();
        assert_eq!(json["instance_id"], inst.id);
        assert_eq!(json["instance_name"], "Neuer Packname");
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[tokio::test]
    async fn thumbnail_downscales_and_caches_large_png() {
        let tmp = std::env::temp_dir().join(format!("gn-thumb-{}", uuid::Uuid::new_v4()));
        let dirs = Dirs::new(&tmp);
        let inst = instance::create(&dirs, "Pack", "1.21.1", instance::Loader::Fabric, None, None).await.unwrap();
        let shot_dir = instance::game_dir(&dirs, &inst.id).join("screenshots");
        tokio::fs::create_dir_all(&shot_dir).await.unwrap();
        let mut big = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut big, 960, 540);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_compression(png::Compression::Fast);
            enc.write_header().unwrap().write_image_data(&vec![120u8; 960 * 540 * 3]).unwrap();
        }
        tokio::fs::write(shot_dir.join("big.png"), &big).await.unwrap();

        let (bytes, ct) = thumbnail(&dirs, &inst.id, "big.png").unwrap();
        assert_eq!(ct, "image/png");
        let dec = png::Decoder::new(std::io::Cursor::new(&bytes)).read_info().unwrap();
        assert_eq!((dec.info().width, dec.info().height), (480, 270));
        let (bytes2, _) = thumbnail(&dirs, &inst.id, "big.png").unwrap();
        assert_eq!(bytes, bytes2);
        tokio::fs::write(shot_dir.join("bad.png"), b"not a valid png").await.unwrap();
        assert!(thumbnail(&dirs, &inst.id, "bad.png").is_err(), "corrupt png must be rejected, never passed through");
        assert!(thumbnail(&dirs, "../bad", "big.png").is_err());
        let _ = std::fs::remove_dir_all(tmp);
    }
}
