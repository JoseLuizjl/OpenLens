use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

pub const HTTP_TIMEOUT: Duration = Duration::from_secs(20);

pub struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn cli(index: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_openlens"));
    command.arg("--offline").arg("--index").arg(index);
    command
}

pub fn serve(index: &Path) -> (Daemon, SocketAddr) {
    let unusable_temp = index.parent().unwrap().join("unusable-temp");
    std::fs::write(&unusable_temp, b"regular file").unwrap();
    let mut command = cli(index);
    command
        .args(["serve", "--port", "0"])
        .env("TEMP", &unusable_temp)
        .env("TMP", &unusable_temp)
        .env("TMPDIR", &unusable_temp);
    launch(command)
}

pub fn launch(mut command: Command) -> (Daemon, SocketAddr) {
    let mut daemon = Daemon(
        command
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

pub fn request(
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

pub fn upload(image: &[u8]) -> Vec<u8> {
    upload_images(&[image])
}

pub fn upload_images(images: &[&[u8]]) -> Vec<u8> {
    let mut body = Vec::new();
    for image in images {
        body.extend_from_slice(b"--openlens-boundary\r\nContent-Disposition: form-data; name=\"image\"; filename=\"query.png\"\r\nContent-Type: image/png\r\n\r\n");
        body.extend_from_slice(image);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(b"--openlens-boundary--\r\n");
    body
}
