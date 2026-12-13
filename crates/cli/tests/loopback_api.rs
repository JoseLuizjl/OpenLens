#![cfg(feature = "daemon")]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use image::{Rgb, RgbImage};
use serde_json::Value;

const HTTP_TIMEOUT: Duration = Duration::from_secs(20);

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn cli(index: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_openlens"));
    command.arg("--offline").arg("--index").arg(index);
    command
}

fn cli_json(index: &Path, args: &[&str]) -> Value {
    let output = cli(index)
        .args(["--format", "json"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn serve(index: &Path) -> (Daemon, SocketAddr) {
    let unusable_temp = index.parent().unwrap().join("unusable-temp");
    std::fs::write(&unusable_temp, b"regular file").unwrap();
    let mut daemon = Daemon(
        cli(index)
            .args(["serve", "--port", "0"])
            .env("TEMP", &unusable_temp)
            .env("TMP", &unusable_temp)
            .env("TMPDIR", &unusable_temp)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stderr = daemon.0.stderr.take().unwrap();
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let mut log = BufReader::new(stderr);
        let mut ready = String::new();
        let result = log.read_line(&mut ready).map(|_| ready);
        let _ = send.send(result);
        let _ = std::io::copy(&mut log, &mut std::io::sink());
    });
    let line = receive.recv_timeout(HTTP_TIMEOUT).unwrap().unwrap();
    let address = line
        .trim()
        .strip_prefix("OpenLens listening at http://")
        .unwrap_or_else(|| panic!("unexpected startup message: {line}"))
        .parse()
        .unwrap();
    (daemon, address)
}

fn request(
    address: SocketAddr,
    host: &str,
    method: &str,
    path: &str,
    headers: &str,
    body: &[u8],
) -> (u16, Vec<u8>) {
    let mut socket = TcpStream::connect_timeout(&address, HTTP_TIMEOUT).unwrap();
    socket.set_read_timeout(Some(HTTP_TIMEOUT)).unwrap();
    socket.set_write_timeout(Some(HTTP_TIMEOUT)).unwrap();
    write!(socket, "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n{headers}Content-Length: {}\r\n\r\n", body.len()).unwrap();
    socket.write_all(body).unwrap();
    let mut response = Vec::new();
    socket.read_to_end(&mut response).unwrap();
    let split = response
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap();
    let header = std::str::from_utf8(&response[..split]).unwrap();
    let status = header
        .split_ascii_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        header
            .to_ascii_lowercase()
            .contains("cache-control: no-store"),
        "{header}"
    );
    (status, response[split + 4..].to_vec())
}

fn upload(image: &[u8]) -> Vec<u8> {
    let mut body = b"--openlens-boundary\r\nContent-Disposition: form-data; name=\"image\"; filename=\"query.png\"\r\nContent-Type: image/png\r\n\r\n".to_vec();
    body.extend_from_slice(image);
    body.extend_from_slice(b"\r\n--openlens-boundary--\r\n");
    body
}

fn json(body: &[u8]) -> Value {
    serde_json::from_slice(body)
        .unwrap_or_else(|_| panic!("invalid JSON: {}", String::from_utf8_lossy(body)))
}

#[test]
fn preview_uses_a_digest_checked_source_in_the_requested_collection() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let primary = temp.path().join("a-source.png");
    let duplicate = temp.path().join("b-source.png");
    let image = RgbImage::from_pixel(768, 384, Rgb([16, 100, 180]));
    image.save(&primary).unwrap();
    let mut encoded = std::fs::read(&primary).unwrap();
    // Insert a valid PNG comment after IHDR so the preview can prove it drops metadata.
    let comment = b"\0\0\0\x1ctEXtComment\0fixture-private-text\xf4\x37\x35\x0a";
    encoded.splice(33..33, comment.iter().copied());
    std::fs::write(&primary, &encoded).unwrap();
    std::fs::write(&duplicate, encoded).unwrap();

    cli_json(&index, &["init"]);
    cli_json(&index, &["collection", "create", "private"]);
    cli_json(&index, &["index", "add", primary.to_str().unwrap()]);
    cli_json(&index, &["index", "add", duplicate.to_str().unwrap()]);
    let result = cli_json(&index, &["search", primary.to_str().unwrap()]);
    let id = result["matches"][0]["asset_id"].as_str().unwrap();
    let (_daemon, address) = serve(&index);
    let host = address.to_string();
    let path = format!("/v1/assets/{id}/preview");
    let get = |path: &str| request(address, &host, "GET", path, "", b"");

    let (status, png) = get(&path);
    assert_eq!(status, 200);
    let preview = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
        .unwrap()
        .into_rgba8();
    assert_eq!(preview.dimensions(), (512, 256));
    assert_eq!(preview.get_pixel(256, 128).0, [16, 100, 180, 255]);
    assert!(
        !png.windows(b"fixture-private-text".len())
            .any(|part| part == b"fixture-private-text")
    );
    let (status, error) = get(&format!("{path}?collection=private"));
    assert_eq!(status, 404);
    assert_eq!(json(&error)["error"]["code"], "asset_not_found");

    let replacement = RgbImage::from_pixel(768, 384, Rgb([210, 70, 16]));
    replacement.save(&primary).unwrap();
    let (status, fallback) = get(&path);
    assert_eq!(status, 200);
    assert_eq!(fallback, png);

    replacement.save(&duplicate).unwrap();
    let (status, error) = get(&path);
    assert_eq!(status, 410);
    assert_eq!(json(&error)["error"]["code"], "preview_unavailable");
    assert!(!String::from_utf8_lossy(&error).contains("source.png"));
    let (status, error) = get("/v1/assets/invalid/preview");
    assert_eq!(status, 400);
    assert_eq!(json(&error)["error"]["code"], "invalid_preview_request");
}

#[test]
fn loopback_api_searches_the_cli_index_and_enforces_origin() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let image = temp.path().join("source.png");
    let altered = temp.path().join("altered.png");
    let absent = temp.path().join("absent.png");
    let mut pixels = RgbImage::from_fn(128, 128, |x, y| {
        Rgb([
            (x * y + 7 * y) as u8,
            (x * 3 + y * y) as u8,
            (x * x + y * 13) as u8,
        ])
    });
    pixels.save(&image).unwrap();
    pixels.put_pixel(64, 64, Rgb([11, 12, 13]));
    pixels.save(&altered).unwrap();
    RgbImage::from_pixel(64, 64, Rgb([0, 255, 0]))
        .save(&absent)
        .unwrap();
    cli_json(&index, &["init"]);
    cli_json(&index, &["collection", "create", "private"]);
    cli_json(&index, &["index", "add", image.to_str().unwrap()]);
    let expected = cli_json(&index, &["search", image.to_str().unwrap()]);
    let (_daemon, address) = serve(&index);
    let authority = address.to_string();

    let get = |path| request(address, &authority, "GET", path, "", b"");
    let (status, body) = get("/v1/health");
    assert_eq!(status, 200);
    assert_eq!(json(&body)["ready"], true);
    let (status, body) = get("/v1/collections");
    assert_eq!(status, 200);
    assert_eq!(json(&body), serde_json::json!(["default", "private"]));
    let (status, body) = get("/v1/index/stats");
    assert_eq!(status, 200);
    assert_eq!(json(&body)["assets"], 1);
    let (status, body) = get("/v1/capabilities");
    assert_eq!(status, 200);
    assert_eq!(json(&body)["network_acquisition"], false);
    let (status, body) = get("/v1/openapi.yaml");
    assert_eq!(status, 200);
    assert!(std::str::from_utf8(&body).unwrap().contains("/v1/search:"));

    let image_bytes = std::fs::read(&image).unwrap();
    let headers = format!(
        "Origin: http://{authority}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: multipart/form-data; boundary=openlens-boundary\r\n"
    );
    let post =
        |path, data: &[u8]| request(address, &authority, "POST", path, &headers, &upload(data));
    let (status, body) = post("/v1/search", &image_bytes);
    assert_eq!(status, 200);
    let result = json(&body);
    assert_eq!(result["status"], "match");
    assert_eq!(result["generation"], expected["generation"]);
    assert_eq!(
        result["matches"][0]["asset_id"],
        expected["matches"][0]["asset_id"]
    );
    assert_eq!(
        result["matches"][0]["occurrences"][0]["display_name"],
        "source.png"
    );
    assert!(result["matches"][0]["occurrences"][0].get("path").is_none());

    let (status, body) = post("/v1/search?collection=private", &image_bytes);
    assert_eq!(status, 200);
    assert_eq!(json(&body)["status"], "no_match");
    let (status, body) = post("/v1/search?intent=copy", &std::fs::read(altered).unwrap());
    assert_eq!(status, 200);
    let copy = json(&body);
    assert_eq!(copy["status"], "partial");
    assert_eq!(
        copy["related"][0]["asset_id"],
        expected["matches"][0]["asset_id"]
    );
    assert_eq!(copy["related"][0]["verification"], "unverified");
    assert!(copy["related"][0]["confidence"].is_null());
    let (status, body) = post("/v1/search", &std::fs::read(absent).unwrap());
    assert_eq!(status, 200);
    assert_eq!(json(&body)["status"], "no_match");
    let (status, body) = post("/v1/search?limit=0", &image_bytes);
    assert_eq!(status, 400);
    assert_eq!(json(&body)["error"]["code"], "invalid_options");
    let (status, body) = post("/v1/search", b"this is not an image");
    assert_eq!(status, 422);
    assert!(json(&body)["error"]["code"].is_string());
    let (status, body) = post("/v1/search", &vec![0; 32 * 1024 * 1024 + 1]);
    assert_eq!(status, 413);
    assert_eq!(json(&body)["error"]["code"], "upload_too_large");

    for (host, headers) in [
        ("invalid.local", ""),
        (authority.as_str(), "Origin: https://example.invalid\r\n"),
        (authority.as_str(), "Sec-Fetch-Site: cross-site\r\n"),
    ] {
        let (status, body) = request(address, host, "GET", "/v1/health", headers, b"");
        assert_eq!(status, 403, "{headers}");
        assert_eq!(json(&body)["error"]["code"], "forbidden_origin");
    }
    let outside = cli(&index)
        .args(["serve", "--host", "0.0.0.0"])
        .output()
        .unwrap();
    assert_eq!(outside.status.code(), Some(2));
}
