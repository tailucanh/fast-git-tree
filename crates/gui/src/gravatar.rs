//! Authors' pictures from Gravatar, when the user turns them on (off by default: each address
//! is sent to gravatar.com as a SHA-256 hash, which can be matched against known addresses).
//!
//! Pictures are fetched one at a time on a thread of their own with the system's `curl`, kept
//! on disk for a week (`avatars/` in the settings folder) and shown as textures. An address
//! without a picture, or a failed download, keeps the coloured initial.

use crate::settings::config_file;
use crossbeam_channel::{Receiver, Sender, unbounded};
use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

/// Pixels asked for: the largest face is 40 points, drawn on screens up to twice as dense.
const SIZE: u32 = 80;
/// How long a picture (or the answer that there is none) is kept on disk.
const KEEP: Duration = Duration::from_secs(7 * 24 * 3600);

enum Face {
    Waiting,
    Ready(TextureHandle),
    Missing,
}

struct Inner {
    on: bool,
    faces: HashMap<String, Face>,
    /// Addresses for the download thread; started on the first one.
    jobs: Option<Sender<String>>,
    done: Option<Receiver<(String, Option<ColorImage>)>>,
}

type Shared = Arc<Mutex<Inner>>;

fn shared(ctx: &Context) -> Shared {
    let id = egui::Id::new("gravatar");
    ctx.data_mut(|d| {
        d.get_temp_mut_or_insert_with(id, || {
            Arc::new(Mutex::new(Inner {
                on: false,
                faces: HashMap::new(),
                jobs: None,
                done: None,
            }))
        })
        .clone()
    })
}

/// Called once a frame: turns the pictures on or off and takes in those that arrived.
pub fn frame(ctx: &Context, on: bool) {
    let shared = shared(ctx);
    let mut inner = shared.lock().unwrap_or_else(PoisonError::into_inner);
    inner.on = on;
    let arrived: Vec<_> = inner
        .done
        .as_ref()
        .map(|rx| rx.try_iter().collect())
        .unwrap_or_default();
    for (email, image) in arrived {
        let face = match image {
            Some(image) => Face::Ready(ctx.load_texture(
                format!("gravatar:{email}"),
                image,
                TextureOptions::LINEAR,
            )),
            None => Face::Missing,
        };
        inner.faces.insert(email, face);
    }
}

/// The picture of `email`, if pictures are on and it has arrived; asks for it otherwise.
pub fn face(ctx: &Context, email: &str) -> Option<TextureHandle> {
    let email = normalize(email);
    if email.is_empty() || !email.contains('@') {
        return None;
    }
    let shared = shared(ctx);
    let mut inner = shared.lock().unwrap_or_else(PoisonError::into_inner);
    if !inner.on {
        return None;
    }
    match inner.faces.get(&email) {
        Some(Face::Ready(texture)) => return Some(texture.clone()),
        Some(Face::Waiting | Face::Missing) => return None,
        None => {}
    }
    if inner.jobs.is_none() {
        let (jobs, rx) = unbounded::<String>();
        let (tx, done) = unbounded();
        let ctx = ctx.clone();
        let started = std::thread::Builder::new()
            .name("gravatar".into())
            .spawn(move || {
                for email in rx {
                    let image = fetch(&email);
                    if tx.send((email, image)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            });
        if started.is_err() {
            return None;
        }
        inner.jobs = Some(jobs);
        inner.done = Some(done);
    }
    if let Some(jobs) = &inner.jobs
        && jobs.send(email.clone()).is_ok()
    {
        inner.faces.insert(email, Face::Waiting);
    }
    None
}

fn normalize(email: &str) -> String {
    email.trim().to_lowercase()
}

/// Gravatar's name for an address: SHA-256 of it, trimmed and in lower case, in hex.
pub fn hash(email: &str) -> String {
    let digest = Sha256::digest(normalize(email).as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// `d=404`: no picture is an error, not a generated one.
pub fn url(email: &str) -> String {
    format!("https://gravatar.com/avatar/{}?s={SIZE}&d=404", hash(email))
}

/// From the disk cache, else from the web.
fn fetch(email: &str) -> Option<ColorImage> {
    let dir = config_file("avatars")?;
    let file = dir.join(hash(email));
    let none = file.with_extension("none");
    if fresh(&none) {
        return None;
    }
    if !fresh(&file) {
        let _ = std::fs::create_dir_all(&dir);
        match download(&url(email), &file) {
            Download::Saved => {}
            Download::NoPicture => {
                let _ = std::fs::write(&none, b"");
                return None;
            }
            // Offline or blocked: ask again next time the app starts.
            Download::Failed => return None,
        }
    }
    decode(&std::fs::read(&file).ok()?)
}

fn fresh(file: &Path) -> bool {
    let modified = std::fs::metadata(file).and_then(|m| m.modified());
    modified.is_ok_and(|t| {
        SystemTime::now()
            .duration_since(t)
            .is_ok_and(|age| age < KEEP)
    })
}

enum Download {
    Saved,
    NoPicture,
    Failed,
}

fn download(url: &str, dest: &Path) -> Download {
    let part: PathBuf = dest.with_extension("part");
    let mut cmd = Command::new("curl");
    cmd.args([
        "--fail",
        "--silent",
        "--location",
        "--max-time",
        "15",
        "--output",
    ])
    .arg(&part)
    .arg(url)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    match cmd.status().map(|s| s.code()) {
        Ok(Some(0)) if std::fs::rename(&part, dest).is_ok() => Download::Saved,
        // curl's code for an HTTP error such as 404.
        Ok(Some(22)) => {
            let _ = std::fs::remove_file(&part);
            Download::NoPicture
        }
        _ => {
            let _ = std::fs::remove_file(&part);
            Download::Failed
        }
    }
}

fn decode(bytes: &[u8]) -> Option<ColorImage> {
    let image = image::load_from_memory(bytes).ok()?.to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, image.as_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_hashed_as_gravatar_expects() {
        let expected = "84059b07d4be67b806386c0aad8070a23f18836bbaae342275dc0a83414c32ee";
        assert_eq!(hash(" MyEmailAddress@example.com "), expected);
        assert_eq!(
            url("myemailaddress@example.com"),
            format!("https://gravatar.com/avatar/{expected}?s=80&d=404")
        );
    }

    #[test]
    fn pictures_decode_and_bad_bytes_do_not() {
        let mut png = Vec::new();
        let picture = image::RgbaImage::from_pixel(2, 3, image::Rgba([10, 20, 30, 255]));
        picture
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encode");
        let decoded = decode(&png).expect("decodes");
        assert_eq!(decoded.size, [2, 3]);
        assert!(decode(b"<html>not a picture</html>").is_none());
    }

    #[test]
    fn nothing_is_asked_while_off() {
        let ctx = Context::default();
        frame(&ctx, false);
        assert!(face(&ctx, "someone@example.com").is_none());
        let shared = shared(&ctx);
        let inner = shared.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(inner.jobs.is_none() && inner.faces.is_empty());
    }
}
