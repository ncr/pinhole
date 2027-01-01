//! A photo from the phone, as Pinhole's camera app or an automation of the
//! phone's own sends it: in the library
//! and announced at once, served from here, and one and the same photo when
//! the source has it at last (docs/phone.md). And one added from here, which
//! is the same while it is sent (docs/service.md, Adding).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use pinhole_core::add::{AddError, Added, Addition};
use pinhole_core::db::Index;
use pinhole_core::kinds::{Failure, Kind, Kinds};
use pinhole_core::service::{self, Config};
use pinhole_core::source::{self, Asset, Body, FetchError, Listing, Rendition, Source, Stored, Ticket, Want};
use serde_json::{json, Value};

/// What the cloud has: ids, and their originals' keys.
static CLOUD: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// What was taken back from it, and whether it is out of reach for that.
static TAKEN_BACK: Mutex<Vec<String>> = Mutex::new(Vec::new());
static OFFLINE: AtomicBool = AtomicBool::new(false);

/// What becomes of the next file sent to it, which until then is on its way.
static SENT: Mutex<Option<Result<Added>>> = Mutex::new(None);

/// A source that has a phone's photos some time after they are taken, as
/// iCloud does. Its key for a file is its length.
struct Cloud;

impl Source for Cloud {
    fn name(&self) -> String {
        "Cloud".into()
    }
    fn kind(&self) -> &'static str {
        "cloud"
    }
    fn library_name(&self) -> String {
        "me".into()
    }
    fn key_of(&self, file: &Path) -> Result<Option<String>> {
        Ok(Some(format!("k{}", file.metadata()?.len())))
    }
    fn accepts(&self) -> &'static [&'static str] {
        &["jpg", "png", "mp4"]
    }
    fn add(&self, _addition: &Addition, _sent: &(dyn Fn(u64, u64) + Sync)) -> Result<Added> {
        loop {
            if let Some(how) = SENT.lock().unwrap().take() {
                return how;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    /// Everything asked of it together goes, or says why not.
    fn take_back(&self, _index: &rusqlite::Connection, ids: &[String]) -> Result<()> {
        if OFFLINE.load(Ordering::SeqCst) {
            return Err(anyhow::anyhow!("no way there"));
        }
        TAKEN_BACK.lock().unwrap().extend(ids.iter().cloned());
        CLOUD.lock().unwrap().retain(|(id, _)| !ids.contains(id));
        Ok(())
    }
    fn list(&self, index: &mut Index, _progress: &(dyn Fn(u64, u64) + Sync)) -> Result<Listing> {
        for (id, key) in CLOUD.lock().unwrap().iter() {
            index.put(&[Asset {
                id: id.clone(), filename: None, item_type: Some("public.jpeg".into()), taken: Some(5), added: Some(6),
                kind: source::Kind::Photo, favorite: false, duration: None, orientation: None, has_location: false,
                location: None, size: None, effect: None, edit: None, subtype: None,
                renditions: vec![Rendition {
                    want: Want::Original, name: "o".into(), key: key.clone(), width: None, height: None, size: None,
                    file_type: Some("public.jpeg".into()),
                }],
            }])?;
        }
        Ok(Listing::default())
    }
    fn changes(&self, _index: &mut Index, _token: &str) -> Result<Listing> {
        Ok(Listing::default())
    }
    fn prepare(&self, _index: &rusqlite::Connection, wanted: &[Stored]) -> Result<Vec<Result<Ticket, FetchError>>> {
        Ok(wanted.iter().map(|_| Err(FetchError::NotFound("nothing is fetched here".into()))).collect())
    }
    fn open(&self, _ticket: &Ticket, _range: Option<(u64, u64)>) -> Result<Body, FetchError> {
        Err(FetchError::NotFound("nothing is fetched here".into()))
    }
}

struct CloudKind;

impl Kind for CloudKind {
    fn kind(&self) -> &str {
        "cloud"
    }
    fn plugin(&self) -> &str {
        "test.cloud"
    }
    fn normal(&self, _entry: &Value) -> Option<Value> {
        Some(json!({"kind": "cloud"}))
    }
    fn id_of(&self, _entry: &Value) -> String {
        "cloud".into()
    }
    fn source(&self, _entry: &Value) -> Result<Arc<dyn Source>> {
        Ok(Arc::new(Cloud))
    }
    fn describe(&self, _entry: &Value) -> Value {
        json!({})
    }
    fn entry_for(&self, _params: &Value) -> Result<Value, Failure> {
        Err(Failure::unsupported("not here"))
    }
}

struct Window {
    out: UnixStream,
    lines: BufReader<UnixStream>,
    next: u64,
    heard: Vec<Value>,
}

impl Window {
    fn connect(socket: &Path) -> Window {
        let deadline = Instant::now() + Duration::from_secs(10);
        let stream = loop {
            match UnixStream::connect(socket) {
                Ok(s) => break s,
                Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => panic!("no service on {}: {e}", socket.display()),
            }
        };
        stream.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        Window { out: stream.try_clone().unwrap(), lines: BufReader::new(stream), next: 1, heard: Vec::new() }
    }

    fn line(&mut self) -> Option<Value> {
        let mut line = String::new();
        match self.lines.read_line(&mut line) {
            Ok(0) => panic!("the service hung up"),
            Ok(_) => Some(serde_json::from_str(&line).unwrap()),
            Err(_) => None,
        }
    }

    fn event(&mut self, secs: u64, wanted: impl Fn(&Value) -> bool) -> Value {
        if let Some(i) = self.heard.iter().position(&wanted) {
            return self.heard.remove(i);
        }
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            if let Some(line) = self.line() {
                if line.get("event").is_some() && wanted(&line) {
                    return line;
                }
                self.heard.push(line);
            }
        }
        panic!("no such event within {secs} s; heard {:#?}", self.heard);
    }

    fn ask(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params);
        self.answer(id)
    }

    fn send(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next;
        self.next += 1;
        writeln!(self.out, "{}", json!({"id": id, "method": method, "params": params})).unwrap();
        id
    }

    fn answer(&mut self, id: u64) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if let Some(line) = self.line() {
                if line["id"] == id {
                    return line;
                }
                self.heard.push(line);
            }
        }
        panic!("no answer to {id} within 30 s");
    }
}

/// Everything the test keeps, gone when it ends, passing or not.
struct Scratch {
    root: PathBuf,
    socket: PathBuf,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A request as the phone makes it: the status, and the answer.
fn request(address: &str, what: &str, token: &str, photo: Option<(&Value, &[u8])>) -> (u16, Value) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut conn = loop {
        match TcpStream::connect(address) {
            Ok(conn) => break conn,
            Err(e) if Instant::now() > deadline => panic!("no way in on {address}: {e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    conn.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    write!(conn, "{what} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {token}\r\n").unwrap();
    if let Some((photo, bytes)) = photo {
        write!(conn, "X-Pinhole-Photo: {photo}\r\nContent-Length: {}\r\n\r\n", bytes.len()).unwrap();
        let _ = conn.write_all(bytes);
    } else {
        write!(conn, "\r\n").unwrap();
    }
    let mut reply = String::new();
    let _ = conn.read_to_string(&mut reply);
    let status = reply.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    (status, reply.split_once("\r\n\r\n").and_then(|(_, b)| serde_json::from_str(b).ok()).unwrap_or(Value::Null))
}

#[test]
fn a_phones_photo_is_here_at_once_and_is_the_sources_own_later() {
    let id = std::process::id();
    let scratch = Scratch {
        root: std::env::temp_dir().join(format!("pinhole-phone-service-{id}")),
        // Not under TMPDIR, which may be too long a path for a socket.
        socket: PathBuf::from("/tmp").join(format!("pinhole-phone-{id}.sock")),
    };
    let root = &scratch.root;
    std::fs::create_dir_all(root.join("state/pinhole")).unwrap();
    std::env::set_var("XDG_STATE_HOME", root.join("state"));
    let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
    let token = "0123456789abcdef".repeat(4);
    std::fs::write(root.join("state/pinhole/phone.json"), json!({"address": address, "token": token}).to_string()).unwrap();
    let entry = json!({"kind": "cloud"});
    let settings = root.join("settings.json");
    std::fs::write(&settings, json!({"sources": [entry], "source": entry}).to_string()).unwrap();
    let kinds = Kinds::new(vec![Arc::new(CloudKind)]);
    let source = kinds.source_for(Some(&entry)).unwrap();
    let location = root.join("data");
    let config = Config {
        library: pinhole_core::storage::library_for(&location, source.as_ref()),
        cache: location.join("cache"),
        location: location.clone(),
        socket: scratch.socket.clone(),
        source,
        kinds,
        limit: None,
        settings,
        plugins: root.join("plugins.json"),
        downloads: 2,
        sync_every: Some(3600),
        given: None,
    };
    std::thread::spawn(move || service::run(config));
    let mut window = Window::connect(&scratch.socket);
    window.event(10, |e| e["event"] == "rounds" && !e["next"].is_null() && !e["last"].is_null());

    let file = root.join("shot.jpg");
    image::RgbImage::from_fn(3000, 2000, |x, y| image::Rgb([(x % 251) as u8, (y % 241) as u8, 90])).save(&file).unwrap();
    let bytes = std::fs::read(&file).unwrap();
    let shot = json!({"id": "PHONE-1", "name": "IMG_1.JPG", "taken": 1_700_000_000_000i64, "width": 3000, "height": 2000,
                      "latitude": 50.0, "longitude": 19.0});

    // Whoever does not know the token learns and leaves nothing.
    assert_eq!(request(&address, "GET /hello", "guess", None).0, 401);
    assert_eq!(request(&address, "PUT /photo", "guess", Some((&shot, &bytes))).0, 401);
    assert!(request(&address, "GET /hello", &token, None).1["name"].is_string());
    // Nor does what is no photo.
    assert_eq!(request(&address, "PUT /photo", &token, Some((&shot, b"not a photo at all"))).0, 500);

    assert_eq!(request(&address, "PUT /photo", &token, Some((&shot, &bytes))), (201, json!({"state": "arrived"})));
    window.event(5, |e| e["event"] == "library_changed" && e["added"] == 1);
    assert_eq!(request(&address, "PUT /photo", &token, Some((&shot, &bytes))), (200, json!({"state": "had"})));
    let original = window.ask("fetch", json!({"asset": "PHONE-1", "kind": "original"}));
    assert_eq!(std::fs::read(original["result"]["path"].as_str().unwrap()).unwrap(), bytes);
    let medium = window.ask("fetch", json!({"asset": "PHONE-1", "kind": "medium"}));
    let medium = image::open(medium["result"]["path"].as_str().unwrap()).unwrap();
    assert_eq!((medium.width(), medium.height()), (2048, 1365));

    // A round before the cloud has it leaves it be; one after makes it the
    // cloud's, under its id, its original still the file sent.
    let round = |window: &mut Window| {
        window.heard.clear();
        window.ask("sync", json!({}));
        window.event(10, |e| e["event"] == "rounds" && e["next"].is_null());
        window.event(10, |e| e["event"] == "rounds" && !e["next"].is_null());
    };
    round(&mut window);
    assert_eq!(window.ask("fetch", json!({"asset": "PHONE-1", "kind": "original"}))["ok"], true);
    CLOUD.lock().unwrap().push(("CLOUD-1".into(), format!("k{}", bytes.len())));
    round(&mut window);
    assert_eq!(window.ask("sources", json!({}))["result"]["sources"][0]["count"], 1);
    assert_eq!(window.ask("fetch", json!({"asset": "PHONE-1", "kind": "original"}))["ok"], false);
    let original = window.ask("fetch", json!({"asset": "CLOUD-1", "kind": "original"}));
    assert_eq!(std::fs::read(original["result"]["path"].as_str().unwrap()).unwrap(), bytes);
    assert_eq!(request(&address, "PUT /photo", &token, Some((&shot, &bytes))), (200, json!({"state": "had"})));

    // An automation sends the file and nothing else, maybe in chunks; the
    // page that says how to make one is anyone's, and has no secret in it.
    image::RgbImage::from_fn(1200, 900, |x, y| image::Rgb([(x % 251) as u8, 90, (y % 241) as u8])).save(&file).unwrap();
    let bytes = std::fs::read(&file).unwrap();
    let chunked = |bytes: &[u8]| {
        let mut conn = TcpStream::connect(&address).unwrap();
        write!(conn, "PUT /photo HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {token}\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
        for part in bytes.chunks(10_000) {
            write!(conn, "{:x}\r\n", part.len()).unwrap();
            conn.write_all(part).unwrap();
            write!(conn, "\r\n").unwrap();
        }
        write!(conn, "0\r\n\r\n").unwrap();
        let mut reply = String::new();
        conn.read_to_string(&mut reply).unwrap();
        reply
    };
    assert!(chunked(&bytes).starts_with("HTTP/1.1 201 "));
    window.event(5, |e| e["event"] == "library_changed" && e["added"] == 1);
    assert!(chunked(&bytes).starts_with("HTTP/1.1 200 "));
    assert_eq!(window.ask("sources", json!({}))["result"]["sources"][0]["count"], 2);
    let mut conn = TcpStream::connect(&address).unwrap();
    write!(conn, "GET /pair HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    let mut page = String::new();
    conn.read_to_string(&mut page).unwrap();
    assert!(page.starts_with("HTTP/1.1 200 ") && page.contains("Shortcuts") && !page.contains(&token));

    // Added from here: in the library before it is sent, whatever it is
    // called where it lies, and the cloud's own once that has it.
    let count = |window: &mut Window| window.ask("sources", json!({}))["result"]["sources"][0]["count"].as_i64().unwrap();
    let come = |e: &Value| e["event"] == "library_changed" && e["added"] == 1;
    let gone = |e: &Value| e["event"] == "library_changed" && e["added"] == 0 && e["removed"] == 1;
    let index = || rusqlite::Connection::open(location.join("library/cloud/me/library.sqlite")).unwrap();
    let file = root.join("desk 1.jpg");
    image::RgbImage::from_fn(900, 700, |x, y| image::Rgb([(x % 241) as u8, (y % 251) as u8, 9])).save(&file).unwrap();
    window.heard.clear();
    let adding = window.send("add", json!({"files": [file]}));
    window.event(10, come);
    assert_eq!(count(&mut window), 3);
    let (here, taken, width): (String, i64, i64) = index()
        .query_row("SELECT a.id, a.asset_date, r.width FROM assets a JOIN renditions r ON r.asset_id = a.id AND r.kind = 'original' WHERE filename = 'desk 1.jpg'",
                   [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
    let modified = file.metadata().unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap();
    assert_eq!((taken, width), (modified.as_millis() as i64, 900));
    let original = window.ask("fetch", json!({"asset": here, "kind": "original"}));
    assert_eq!(std::fs::read(original["result"]["path"].as_str().unwrap()).unwrap(), std::fs::read(&file).unwrap());
    CLOUD.lock().unwrap().push(("CLOUD-2".into(), format!("k{}", file.metadata().unwrap().len())));
    *SENT.lock().unwrap() = Some(Ok(Added { id: Some("CLOUD-2".into()), ..Added::default() }));
    assert_eq!(window.answer(adding)["result"]["added"], 1);
    round(&mut window);
    assert_eq!(count(&mut window), 3);
    let became: String = index().query_row("SELECT asset_id FROM became WHERE was = ?1", [&here], |r| r.get(0)).unwrap();
    assert_eq!(became, "CLOUD-2");

    // Not taken, or the cloud's all along though not listed here: it goes again.
    image::RgbImage::from_pixel(640, 480, image::Rgb([9, 90, 200])).save(&file).unwrap();
    let png = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/series/grain.png");
    for (file, how) in [(&file, Err(AddError::new("over_quota", "full").into())), (&png, Ok(Added { duplicate: true, ..Added::default() }))] {
        window.heard.clear();
        let adding = window.send("add", json!({"files": [file]}));
        window.event(10, come);
        *SENT.lock().unwrap() = Some(how);
        window.answer(adding);
        window.event(5, gone);
        assert_eq!(count(&mut window), 3);
    }
    // A video waits for the cloud, as does what only says it is a photo.
    let clip = root.join("clip.mp4");
    std::fs::write(&clip, b"not looked into here").unwrap();
    std::fs::write(&file, b"nor is this a picture").unwrap();
    for file in [&clip, &file] {
        *SENT.lock().unwrap() = Some(Ok(Added::default()));
        assert_eq!(window.ask("add", json!({"files": [file]}))["result"]["added"], 1);
        assert_eq!(count(&mut window), 3);
    }

    // What was added from here can be taken back, and only that: nothing
    // goes when one of those asked for came another way, or while the
    // cloud is out of reach.
    let source = window.ask("sources", json!({}))["result"]["current"].clone();
    let back = |window: &mut Window, assets: Value, source: &Value| window.ask("take_back", json!({"assets": assets, "source": source}));
    let refused = back(&mut window, json!(["CLOUD-2", "CLOUD-1"]), &source);
    assert_eq!(refused["error"]["code"], "not_added", "{refused}");
    assert_eq!(back(&mut window, json!(["CLOUD-2"]), &json!("folder:/else"))["error"]["code"], "other_source");
    assert_eq!(window.ask("take_back", json!({"assets": ["CLOUD-2"]}))["error"]["code"], "bad_request");
    OFFLINE.store(true, Ordering::SeqCst);
    assert_eq!(back(&mut window, json!(["CLOUD-2"]), &source)["error"]["code"], "unavailable");
    OFFLINE.store(false, Ordering::SeqCst);
    assert_eq!((count(&mut window), TAKEN_BACK.lock().unwrap().len()), (3, 0));
    window.heard.clear();
    assert_eq!(back(&mut window, json!(["CLOUD-2"]), &source)["result"]["taken_back"], 1);
    window.event(5, gone);
    assert_eq!(count(&mut window), 2);
    assert_eq!(back(&mut window, json!(["CLOUD-2"]), &source)["error"]["code"], "not_added");

    // One the cloud has taken and not listed yet, still here ahead of it.
    image::RgbImage::from_pixel(500, 480, image::Rgb([200, 90, 20])).save(&file).unwrap();
    *SENT.lock().unwrap() = Some(Ok(Added { id: Some("CLOUD-3".into()), ..Added::default() }));
    assert_eq!(window.ask("add", json!({"files": [file]}))["result"]["added"], 1);
    assert_eq!(count(&mut window), 3);
    assert_eq!(back(&mut window, json!(["CLOUD-3"]), &source)["result"]["taken_back"], 1);
    round(&mut window);
    assert_eq!(count(&mut window), 2);
    assert_eq!(*TAKEN_BACK.lock().unwrap(), ["CLOUD-2", "CLOUD-3"]);

    // Forgotten, the phone is let in no more.
    assert_eq!(window.ask("forget_phone", json!({}))["ok"], true);
    assert_eq!(request(&address, "GET /hello", &token, None).0, 401);
}
