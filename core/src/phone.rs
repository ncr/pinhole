//! A phone's photos, sent here by Pinhole's camera app (ios/) the moment
//! they are taken, ahead of iCloud (docs/phone.md). This is the way in: a
//! small HTTP server on this computer's Tailscale address alone, which
//! encrypts what comes and lets in only the person's own devices, and on it
//! only a phone paired with this computer, by a token it was given in a QR
//! code (`pinhole phone`). Off until a phone is paired. What becomes of a
//! photo is the service's (service.rs, `arrive`).

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};

use crate::source::Location;
use crate::stream::{read_head, respond};

/// Where it listens, on the address the pairing says.
const PORT: u16 = 8747;
/// The biggest photo taken: a 48 MP one is some 15 MB, a raw one 80.
const MAX_BYTES: u64 = 200 << 20;
const CONNECTIONS_MAX: usize = 8;
/// How long until the address is tried again: Tailscale may not be up yet
/// as this computer starts.
const RETRY: Duration = Duration::from_secs(10);

/// A photo as the phone describes it, in the `X-Pinhole-Photo` header.
#[derive(Debug, Clone, PartialEq)]
pub struct Photo {
    /// The phone's own id for it, which iCloud's becomes.
    pub id: String,
    pub name: String,
    /// Milliseconds since the epoch.
    pub taken: i64,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub location: Option<Location>,
}

impl Photo {
    fn parse(header: &str) -> Option<Photo> {
        let v: Value = serde_json::from_str(header).ok()?;
        let plain = |s: &&str| {
            !s.is_empty() && s.len() <= 128 && !s.starts_with('.') && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        Some(Photo {
            id: v["id"].as_str().filter(plain)?.to_owned(),
            name: v["name"].as_str().filter(plain)?.to_owned(),
            taken: v["taken"].as_i64()?,
            width: v["width"].as_i64(),
            height: v["height"].as_i64(),
            location: v["latitude"].as_f64().zip(v["longitude"].as_f64()).and_then(|(lat, lon)| Location::new(lat, lon)),
        })
    }
}

/// What became of a photo sent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Taken {
    /// In the library now.
    Arrived,
    /// There already: sent before, or iCloud was first.
    Had,
    /// The source shown is not one the phone's photos come to: the phone
    /// tries again later.
    NoPlace,
}

/// What the phone was given: where this computer is and what lets it in.
struct Pairing {
    address: SocketAddr,
    token: String,
}

/// Only this account's to read: the token is in it.
pub fn path() -> PathBuf {
    crate::synced::root().with_file_name("phone.json")
}

fn read(path: &Path) -> Option<Pairing> {
    let v: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let token = v["token"].as_str().filter(|t| t.len() >= 32)?.to_owned();
    Some(Pairing { address: v["address"].as_str()?.parse().ok()?, token })
}

/// This computer's address among the person's own devices.
fn tailscale_address() -> Result<IpAddr> {
    let out = std::process::Command::new("tailscale")
        .args(["ip", "-4"])
        .output()
        .context("a phone reaches this computer over Tailscale, which is not installed")?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .and_then(|line| line.trim().parse().ok())
        .ok_or_else(|| anyhow!("a phone reaches this computer over Tailscale, which is not connected"))
}

/// The link that pairs a phone with this computer, and its QR code, a line
/// of 0s and 1s a row. The token stays the same for a second phone, and
/// until `forget`.
pub fn pair(path: &Path) -> Result<Value> {
    let pairing = match read(path) {
        Some(pairing) => pairing,
        None => {
            let bytes: [u8; 32] = rand::random();
            let token = bytes.iter().map(|b| format!("{b:02x}")).collect();
            let pairing = Pairing { address: SocketAddr::new(tailscale_address()?, PORT), token };
            write(path, &pairing)?;
            pairing
        }
    };
    let name = crate::synced::computer();
    let link = format!("pinhole-camera://pair?name={name}&address={}&token={}", pairing.address, pairing.token);
    let code = qrcode::QrCode::with_error_correction_level(&link, qrcode::EcLevel::L)?;
    let qr: Vec<String> = code
        .to_colors()
        .chunks(code.width())
        .map(|row| row.iter().map(|c| if *c == qrcode::Color::Dark { '1' } else { '0' }).collect())
        .collect();
    Ok(json!({"name": name, "link": link, "qr": qr}))
}

fn write(path: &Path, pairing: &Pairing) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        crate::storage::private_dir(dir)?;
    }
    let part = path.with_extension("json.part");
    let _ = std::fs::remove_file(&part);
    let text = json!({"address": pairing.address.to_string(), "token": pairing.token}).to_string();
    std::fs::File::options().write(true).create_new(true).mode(0o600).open(&part)?.write_all(text.as_bytes())?;
    std::fs::rename(&part, path)?;
    Ok(())
}

/// No phone paired so far gets in any more.
pub fn forget(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// What takes a photo in: how it is described, its bytes and how many.
pub type Take = dyn Fn(&Photo, &mut dyn Read, u64) -> Result<Taken> + Send + Sync;

/// Listens once a phone is paired (`paired` tells of one), for good.
pub fn listen(path: PathBuf, paired: mpsc::Receiver<()>, take: Arc<Take>) {
    let listener = loop {
        let wait = match read(&path) {
            Some(pairing) => match TcpListener::bind(pairing.address) {
                Ok(listener) => {
                    eprintln!("pinholed: a phone's photos taken on {}", pairing.address);
                    break listener;
                }
                Err(_) => RETRY,
            },
            None => Duration::MAX,
        };
        match if wait == Duration::MAX { paired.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected) } else { paired.recv_timeout(wait) } {
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
            _ => continue,
        }
    };
    let open = Arc::new(AtomicUsize::new(0));
    for mut conn in listener.incoming().flatten() {
        if open.fetch_add(1, Ordering::SeqCst) >= CONNECTIONS_MAX {
            open.fetch_sub(1, Ordering::SeqCst);
            let _ = conn.set_write_timeout(Some(Duration::from_secs(1)));
            let _ = respond(&mut conn, "503 Service Unavailable", &[]);
            continue;
        }
        let (path, take, counted) = (path.clone(), take.clone(), Counted(open.clone()));
        std::thread::spawn(move || {
            if let Err(e) = serve(conn, &path, &*take) {
                eprintln!("pinholed: from the phone: {e:#}");
            }
            drop(counted);
        });
    }
}

/// A connection counted out however its thread ends.
struct Counted(Arc<AtomicUsize>);

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The same time however much of it is right.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

/// One request: `GET /hello`, whether this computer is there and knows the
/// phone, or `PUT /photo`.
fn serve(mut conn: TcpStream, path: &Path, take: &Take) -> Result<()> {
    conn.set_write_timeout(Some(Duration::from_secs(30)))?;
    let Some((head, begun)) = read_head(&mut conn)? else {
        return respond(&mut conn, "431 Request Header Fields Too Large", &[]);
    };
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.lines();
    let request = lines.next().unwrap_or("").to_owned();
    let headers: Vec<(String, &str)> =
        lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.to_ascii_lowercase(), v.trim())).collect();
    let header = |name: &str| headers.iter().find(|(k, _)| k == name).map(|(_, v)| *v);

    let token = header("authorization").and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
    if !read(path).is_some_and(|p| same(&p.token, token)) {
        return respond(&mut conn, "401 Unauthorized", &[]);
    }
    let mut request = request.split_whitespace();
    match (request.next().unwrap_or(""), request.next().unwrap_or("")) {
        ("GET", "/hello") => answer(&mut conn, "200 OK", &json!({"name": crate::synced::computer()})),
        ("PUT", "/photo") => {
            let Some(photo) = header("x-pinhole-photo").and_then(Photo::parse) else {
                return respond(&mut conn, "400 Bad Request", &[]);
            };
            let Some(length) = header("content-length").and_then(|v| v.parse::<u64>().ok()) else {
                return respond(&mut conn, "411 Length Required", &[]);
            };
            if length == 0 || length > MAX_BYTES {
                return respond(&mut conn, "413 Content Too Large", &[]);
            }
            if header("expect").is_some_and(|v| v.eq_ignore_ascii_case("100-continue")) {
                conn.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
            }
            let mut body = std::io::Cursor::new(begun).chain(conn.try_clone()?).take(length);
            match take(&photo, &mut body, length) {
                Ok(Taken::Arrived) => answer(&mut conn, "201 Created", &json!({"state": "arrived"})),
                Ok(Taken::Had) => answer(&mut conn, "200 OK", &json!({"state": "had"})),
                Ok(Taken::NoPlace) => answer(&mut conn, "409 Conflict", &json!({"state": "no_place"})),
                Err(e) => {
                    let _ = respond(&mut conn, "500 Internal Server Error", &[]);
                    Err(e.context(photo.name))
                }
            }
        }
        _ => respond(&mut conn, "404 Not Found", &[]),
    }
}

fn answer(conn: &mut TcpStream, status: &str, body: &Value) -> Result<()> {
    let body = body.to_string();
    respond(conn, status, &[("Content-Type", "application/json".into()), ("Content-Length", body.len().to_string())])?;
    conn.write_all(body.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_photo_is_described_in_plain_names_only() {
        let photo = Photo::parse(r#"{"id":"A-1","name":"IMG_1.HEIC","taken":5,"width":4,"height":3,"latitude":50.0,"longitude":19.0}"#).unwrap();
        assert_eq!((photo.id.as_str(), photo.taken, photo.width), ("A-1", 5, Some(4)));
        assert_eq!(photo.location, Location::new(50.0, 19.0));
        for bad in [r#"{"id":"../x","name":"a.heic","taken":1}"#, r#"{"id":"x","name":"a/b.heic","taken":1}"#, r#"{"id":"x","name":"a.heic"}"#, "x"] {
            assert_eq!(Photo::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_link_stays_until_forgotten_and_only_this_account_reads_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("pinhole-phone-{}", std::process::id()));
        let file = dir.join("phone.json");
        write(&file, &Pairing { address: "127.0.0.1:1".parse().unwrap(), token: "a".repeat(64) }).unwrap();
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        let made = pair(&file).unwrap();
        assert!(made["link"].as_str().unwrap().starts_with("pinhole-camera://pair?name="));
        assert_eq!(made["link"], pair(&file).unwrap()["link"]);
        let rows = made["qr"].as_array().unwrap();
        assert!(rows.iter().all(|r| r.as_str().unwrap().len() == rows.len()));
        forget(&file).unwrap();
        forget(&file).unwrap();
        assert!(read(&file).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
