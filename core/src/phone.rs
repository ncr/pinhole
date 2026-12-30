//! A phone's photos, sent here by an automation in its Shortcuts app as the
//! Camera is closed, or by Pinhole's camera app (ios/) the moment they are
//! taken: ahead of iCloud (docs/phone.md). This is the way in: a
//! small HTTP server on this computer's Tailscale address alone, which
//! encrypts what comes and lets in only the person's own devices, and on it
//! only a phone paired with this computer, by a token it was given in a QR
//! code (`pinhole phone`). Off until a phone is paired. What becomes of a
//! photo is the service's (service.rs, `arrive`).

use std::io::{BufRead, BufReader, Read, Write};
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

/// The steps that set the phone up, with what lets it in to copy.
const PAGE: &str = include_str!("phone.html");

/// A photo as the camera app describes it, in the `X-Pinhole-Photo` header,
/// or as the file itself does: an automation sends nothing but that.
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

    /// From the file's EXIF; `now` when it does not say when it was taken.
    pub fn of_file(file: &Path, extension: &str, now: i64) -> Photo {
        use exif::{In, Tag};
        let exif = std::fs::File::open(file).ok().and_then(|f| exif::Reader::new().read_from_container(&mut BufReader::new(f)).ok());
        let field = |tag| exif.as_ref().and_then(|e| e.get_field(tag, In::PRIMARY));
        let number = |tag| field(tag).and_then(|f| f.value.get_uint(0)).map(i64::from);
        let text = |tag| match field(tag).map(|f| &f.value) {
            Some(exif::Value::Ascii(parts)) => parts.first().map(|b| String::from_utf8_lossy(b).trim_matches(['\0', ' ']).to_owned()),
            _ => None,
        };
        let degrees = |tag, side, minus: &str| match field(tag).map(|f| &f.value) {
            Some(exif::Value::Rational(v)) if v.len() == 3 => {
                let d = v[0].to_f64() + v[1].to_f64() / 60.0 + v[2].to_f64() / 3600.0;
                Some(if text(side).as_deref() == Some(minus) { -d } else { d })
            }
            _ => None,
        };
        let taken = text(Tag::DateTimeOriginal).and_then(|at| {
            let millis = text(Tag::SubSecTimeOriginal).and_then(|s| format!("0.{s}").parse::<f64>().ok()).map_or(0, |s| (s * 1000.0) as i64);
            taken_at(&at, text(Tag::OffsetTimeOriginal).as_deref()).map(|t| t + millis)
        });
        let named = text(Tag::DateTimeOriginal).filter(|_| taken.is_some()).map(|at| at.replace(':', "").replace(' ', "_"));
        let id = format!("phone-{:032x}", rand::random::<u128>());
        Photo {
            name: format!("IMG_{}.{}", named.as_deref().unwrap_or(&id[6..14]), extension.to_ascii_uppercase()),
            id,
            taken: taken.unwrap_or(now),
            // As they lie in the file, not turned: so iCloud has them too.
            width: number(Tag::PixelXDimension),
            height: number(Tag::PixelYDimension),
            location: degrees(Tag::GPSLatitude, Tag::GPSLatitudeRef, "S")
                .zip(degrees(Tag::GPSLongitude, Tag::GPSLongitudeRef, "W"))
                .and_then(|(lat, lon)| Location::new(lat, lon)),
        }
    }
}

/// EXIF's time in milliseconds since the epoch; here's own time where it
/// does not say how far that is from Greenwich.
fn taken_at(at: &str, offset: Option<&str>) -> Option<i64> {
    use chrono::{DateTime, Local, NaiveDateTime};
    if let Some(t) = offset.and_then(|o| DateTime::parse_from_str(&format!("{at} {o}"), "%Y:%m:%d %H:%M:%S %:z").ok()) {
        return Some(t.timestamp_millis());
    }
    let here = NaiveDateTime::parse_from_str(at, "%Y:%m:%d %H:%M:%S").ok()?;
    here.and_local_timezone(Local).earliest().map(|t| t.timestamp_millis())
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
    // A page of this computer's own; what is after the # stays on the phone.
    let link = format!("http://{0}/pair#name={name}&address={0}&token={1}", pairing.address, pairing.token);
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

/// What takes a photo in: how it is described, if it is, its bytes, and how
/// many when that is known ahead.
pub type Take = dyn Fn(Option<&Photo>, &mut dyn Read, Option<u64>) -> Result<Taken> + Send + Sync;

/// A body in chunks, as HTTP has it when its length is not known ahead.
struct Chunked<R> {
    from: R,
    /// Of the chunk being read; None before the first and between two.
    left: Option<u64>,
    total: u64,
    ended: bool,
}

impl<R: BufRead> Chunked<R> {
    fn new(from: R) -> Self {
        Chunked { from, left: None, total: 0, ended: false }
    }

    fn line(&mut self) -> std::io::Result<String> {
        let mut line = String::new();
        (&mut self.from).take(1024).read_line(&mut line)?;
        Ok(line.trim_end().to_owned())
    }
}

impl<R: BufRead> Read for Chunked<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        use std::io::{Error, ErrorKind};
        if self.ended || buffer.is_empty() {
            return Ok(0);
        }
        let left = match self.left {
            Some(left) => left,
            None => {
                let line = self.line()?;
                let size = u64::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16)
                    .map_err(|_| Error::new(ErrorKind::InvalidData, "no chunk where one should be"))?;
                self.total = self.total.saturating_add(size);
                if self.total > MAX_BYTES {
                    return Err(Error::new(ErrorKind::InvalidData, "too big"));
                }
                if size == 0 {
                    self.ended = true;
                    return Ok(0);
                }
                size
            }
        };
        let most = buffer.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        let got = self.from.read(&mut buffer[..most])?;
        if got == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        self.left = Some(left - got as u64);
        if self.left == Some(0) {
            self.line()?;
            self.left = None;
        }
        Ok(got)
    }
}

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

/// One request: `GET /pair`, the page that sets the phone up, which holds no
/// secret and is anyone's; `GET /hello`, whether this computer is there and
/// knows the phone; or `PUT /photo`.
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

    if request.starts_with("GET /pair ") {
        respond(&mut conn, "200 OK", &[
            ("Content-Type", "text/html; charset=utf-8".into()),
            ("Content-Length", PAGE.len().to_string()),
            ("Cache-Control", "no-store".into()),
            ("Referrer-Policy", "no-referrer".into()),
            ("Content-Security-Policy", "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; frame-ancestors 'none'".into()),
        ])?;
        return Ok(conn.write_all(PAGE.as_bytes())?);
    }
    let token = header("authorization").and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
    if !read(path).is_some_and(|p| same(&p.token, token)) {
        return respond(&mut conn, "401 Unauthorized", &[]);
    }
    let mut request = request.split_whitespace();
    match (request.next().unwrap_or(""), request.next().unwrap_or("")) {
        ("GET", "/hello") => answer(&mut conn, "200 OK", &json!({"name": crate::synced::computer()})),
        ("PUT", "/photo") => {
            let photo = header("x-pinhole-photo").map(Photo::parse);
            if photo == Some(None) {
                return respond(&mut conn, "400 Bad Request", &[]);
            }
            let photo = photo.flatten();
            let chunked = header("transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked"));
            let length = header("content-length").and_then(|v| v.parse::<u64>().ok()).filter(|_| !chunked);
            if length.is_none() && !chunked {
                return respond(&mut conn, "411 Length Required", &[]);
            }
            if length.is_some_and(|n| n == 0 || n > MAX_BYTES) {
                return respond(&mut conn, "413 Content Too Large", &[]);
            }
            if header("expect").is_some_and(|v| v.eq_ignore_ascii_case("100-continue")) {
                conn.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
            }
            let body = std::io::Cursor::new(begun).chain(conn.try_clone()?);
            let mut body: Box<dyn Read> = match length {
                Some(length) => Box::new(body.take(length)),
                None => Box::new(Chunked::new(BufReader::new(body))),
            };
            match take(photo.as_ref(), &mut *body, length) {
                Ok(Taken::Arrived) => answer(&mut conn, "201 Created", &json!({"state": "arrived"})),
                Ok(Taken::Had) => answer(&mut conn, "200 OK", &json!({"state": "had"})),
                Ok(Taken::NoPlace) => answer(&mut conn, "409 Conflict", &json!({"state": "no_place"})),
                Err(e) => {
                    let _ = respond(&mut conn, "500 Internal Server Error", &[]);
                    Err(e.context(photo.map_or_else(|| "a photo".to_owned(), |p| p.name)))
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
    fn a_body_in_chunks_is_read_whole_or_not_at_all() {
        let read = |text: &str| {
            let mut out = String::new();
            Chunked::new(BufReader::new(text.as_bytes())).read_to_string(&mut out).map(|_| out)
        };
        assert_eq!(read("4\r\nPinh\r\n3;x=1\r\nole\r\n0\r\n\r\n").unwrap(), "Pinhole");
        for cut in ["4\r\nPi", "4\r\nPinh\r\n", "zz\r\n", "fffffffff\r\nx"] {
            assert!(read(cut).is_err(), "{cut}");
        }
    }

    #[test]
    fn a_time_is_where_it_was_taken() {
        assert_eq!(taken_at("2026:12:30 18:12:03", Some("+01:00")), Some(1_798_650_723_000));
        assert!(taken_at("2026:12:30 18:12:03", None).is_some());
        assert_eq!(taken_at("0000:00:00 00:00:00", Some("+01:00")), None);
    }

    #[test]
    fn the_link_stays_until_forgotten_and_only_this_account_reads_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("pinhole-phone-{}", std::process::id()));
        let file = dir.join("phone.json");
        write(&file, &Pairing { address: "127.0.0.1:1".parse().unwrap(), token: "a".repeat(64) }).unwrap();
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        let made = pair(&file).unwrap();
        assert!(made["link"].as_str().unwrap().starts_with("http://127.0.0.1:1/pair#name="));
        assert_eq!(made["link"], pair(&file).unwrap()["link"]);
        let rows = made["qr"].as_array().unwrap();
        assert!(rows.iter().all(|r| r.as_str().unwrap().len() == rows.len()));
        forget(&file).unwrap();
        forget(&file).unwrap();
        assert!(read(&file).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
