#![cfg(feature = "daemon")]

#[path = "support/loopback.rs"]
mod loopback;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

use image::{Rgb, RgbImage};
use loopback::{HTTP_TIMEOUT, cli, request, serve, upload, upload_images};
use serde_json::Value;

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

fn json(body: &[u8]) -> Value {
    serde_json::from_slice(body)
        .unwrap_or_else(|_| panic!("invalid JSON: {}", String::from_utf8_lossy(body)))
}

#[test]
fn reports_local_model_inventory_and_artifact_availability_over_loopback() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    cli_json(&index, &["init"]);
    let (_daemon, address) = serve(&index);
    let host = address.to_string();
    let get = |route: &str| {
        let (status, body) = request(address, &host, "GET", route, "", b"");
        (status, body)
    };
    let (status, body) = get("/v1/models");
    assert_eq!(status, 200);
    assert_eq!(
        json(&body),
        serde_json::json!({"models": [], "next_after":null})
    );

    let artifact = temp.path().join("fixture.onnx");
    let manifest = temp.path().join("fixture.json");
    std::fs::write(
        &artifact,
        include_bytes!("../../../fixtures/onnx/flatten.onnx"),
    )
    .unwrap();
    let mut metadata = json(include_bytes!("../../../fixtures/onnx/flatten.json"));
    metadata["artifact"]["source"] =
        serde_json::json!("https://private-model.example.invalid/fixture.onnx");
    let id = metadata["id"].as_str().unwrap().to_owned();
    for revision in ["inventory-v1", "inventory-v2"] {
        metadata["revision"] = serde_json::json!(revision);
        std::fs::write(&manifest, serde_json::to_vec(&metadata).unwrap()).unwrap();
        cli_json(
            &index,
            &[
                "models",
                "install",
                "--manifest",
                manifest.to_str().unwrap(),
                "--artifact",
                artifact.to_str().unwrap(),
            ],
        );
    }
    let (status, body) = get("/v1/models?limit=1");
    assert_eq!(status, 200);
    assert!(!String::from_utf8_lossy(&body).contains("private-model"));
    let first = json(&body);
    let model = &first["models"][0];
    assert_eq!(model["id"], id);
    assert_eq!(model["revision"], "inventory-v1");
    assert_eq!(model["artifact_state"], "present");
    assert_eq!(model["providers"], metadata["providers"]);
    assert_eq!(model["license"], metadata["license"]);
    assert_eq!(model["size_bytes"], metadata["artifact"]["size_bytes"]);

    let cursor = first["next_after"].as_str().unwrap();
    assert_eq!(cursor, format!("{id}@inventory-v1"));
    let next = format!("/v1/models?limit=1&after={cursor}");
    let (status, body) = get(&next);
    assert_eq!(status, 200);
    let second = json(&body);
    assert_eq!(second["models"][0]["revision"], "inventory-v2");
    assert!(second["next_after"].is_null());

    let registered = index
        .join("models")
        .join(format!("model-{id}"))
        .join("rev-inventory-v2")
        .join("model.onnx");
    std::fs::write(&registered, b"short").unwrap();
    assert_eq!(
        json(&get(&next).1)["models"][0]["artifact_state"],
        "size_mismatch"
    );
    std::fs::remove_file(&registered).unwrap();
    assert_eq!(
        json(&get(&next).1)["models"][0]["artifact_state"],
        "missing"
    );
    std::fs::create_dir(&registered).unwrap();
    assert_eq!(
        json(&get(&next).1)["models"][0]["artifact_state"],
        "invalid_type"
    );
    assert_eq!(get("/v1/models?limit=101").0, 400);
    assert_eq!(get("/v1/models?after=invalid").0, 400);
}

fn read_ingest_event(reader: &mut impl BufRead) -> (String, Value) {
    let mut id = None;
    let mut line = String::new();
    loop {
        line.clear();
        assert!(
            reader.read_line(&mut line).unwrap() > 0,
            "missing ingest event"
        );
        if let Some(value) = line.trim_end().strip_prefix("id: ") {
            id = Some(value.to_owned());
        }
        if let Some(payload) = line.trim_end().strip_prefix("data: ") {
            return (id.expect("ingest event ID"), json(payload.as_bytes()));
        }
    }
}

#[test]
fn searches_local_batches_and_replays_completed_rows_over_loopback() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let source = temp.path().join("indexed.png");
    let manifest = temp.path().join("private-batch-file.jsonl");
    RgbImage::from_pixel(32, 32, Rgb([28, 92, 176]))
        .save(&source)
        .unwrap();
    cli_json(&index, &["init"]);
    cli_json(&index, &["collection", "create", "private"]);
    cli_json(&index, &["index", "add", source.to_str().unwrap()]);
    let expected = cli_json(&index, &["search", source.to_str().unwrap()]);
    let copy_baseline = cli_json(
        &index,
        &["search", source.to_str().unwrap(), "--intent", "copy"],
    );
    assert_eq!(copy_baseline["status"], "partial");
    let rows = [
        serde_json::json!({"image":"indexed.png","limit":1}),
        serde_json::json!({"image":"indexed.png","collection":"private"}),
        serde_json::json!({"image":"indexed.png","intent":"copy"}),
        serde_json::json!({"image":"//batch-policy.invalid/share/private-image.png"}),
        serde_json::json!({"private_manifest_field":"private-raw-row"}),
    ];
    std::fs::write(
        &manifest,
        rows.iter()
            .map(|row| format!("{row}\n"))
            .collect::<String>(),
    )
    .unwrap();
    let (_daemon, address) = serve(&index);
    let host = address.to_string();
    let headers = "Content-Type: application/json\r\n";
    let batch = |body: Value, headers| {
        request(
            address,
            &host,
            "POST",
            "/v1/search/batch",
            headers,
            body.to_string().as_bytes(),
        )
    };
    let get = |route: &str, headers| request(address, &host, "GET", route, headers, b"");

    assert_eq!(
        batch(
            serde_json::json!({"manifest":manifest}),
            "Content-Type: application/json\r\nOrigin: https://example.invalid\r\n",
        )
        .0,
        403
    );
    assert_eq!(
        batch(serde_json::json!({"manifest":"relative.jsonl"}), headers).0,
        422
    );
    let (status, body) = batch(serde_json::json!({"manifest":manifest}), headers);
    assert_eq!(status, 202);
    let accepted = json(&body);
    let path = accepted["status_url"].as_str().unwrap();
    let events_path = format!("{path}/events");
    let (status, body) = get(&events_path, "");
    assert_eq!(status, 200);
    let events = String::from_utf8(body).unwrap();
    assert!(events.contains(r#""state":"queued","rows_done":0"#));
    for rows_done in 1..=5 {
        assert!(events.contains(&format!(r#""state":"running","rows_done":{rows_done}"#)));
    }
    assert!(events.contains(r#""state":"finished","rows_done":5"#));
    let (status, body) = get(&events_path, "Last-Event-ID: 6\r\n");
    assert_eq!(status, 200);
    let replay = String::from_utf8(body).unwrap();
    assert!(!replay.contains(r#""rows_done":4"#));
    assert!(replay.contains(r#""state":"running","rows_done":5"#));
    assert!(replay.contains(r#""state":"finished","rows_done":5"#));

    let (status, body) = get(path, "");
    assert_eq!(status, 200);
    let job = json(&body);
    assert_eq!(job["state"], "finished");
    assert_eq!(job["rows_done"], 5);
    let result = &job["result"];
    assert_eq!(result["failed_rows"], 3, "{result}");
    let rows = result["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(
        rows[0]["result"]["matches"][0]["asset_id"],
        expected["matches"][0]["asset_id"]
    );
    assert_eq!(rows[1]["result"]["status"], "no_match");
    assert_eq!(rows[1]["result"]["collection"], "private");
    assert_eq!(rows[2]["status"], "partial");
    assert_eq!(rows[2]["result"]["intent"], "copy");
    assert_eq!(
        rows[2]["result"]["degraded_capabilities"],
        copy_baseline["degraded_capabilities"]
    );
    assert_eq!(
        rows[2]["result"]["matches"][0]["asset_id"],
        expected["matches"][0]["asset_id"]
    );
    assert_eq!(rows[3]["status"], "error");
    assert_eq!(rows[4]["status"], "error");
    let response = String::from_utf8(body).unwrap();
    for redacted in [
        "private-batch-file",
        "private-image",
        "batch-policy.invalid",
        "private_manifest_field",
        "private-raw-row",
    ] {
        assert!(!response.contains(redacted));
    }

    std::fs::write(&manifest, "{}\n".repeat(65)).unwrap();
    let (status, body) = batch(serde_json::json!({"manifest":manifest}), headers);
    assert_eq!(status, 202);
    let too_large = json(&body);
    let rejected_path = too_large["status_url"].as_str().unwrap();
    assert_eq!(get(&format!("{rejected_path}/events"), "").0, 200);
    let (status, body) = get(rejected_path, "");
    assert_eq!(status, 200);
    let rejected = json(&body);
    assert_eq!(rejected["state"], "failed");
    assert_eq!(rejected["rows_done"], 0);
    assert_eq!(rejected["error"]["code"], "invalid_batch_manifest");
}

#[test]
fn runs_async_searches_and_replays_real_progress_over_loopback() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let source = temp.path().join("async-source.png");
    RgbImage::from_pixel(32, 32, Rgb([180, 84, 27]))
        .save(&source)
        .unwrap();
    cli_json(&index, &["init"]);
    cli_json(&index, &["index", "add", source.to_str().unwrap()]);
    let expected = cli_json(&index, &["search", source.to_str().unwrap()]);
    let (_daemon, address) = serve(&index);
    let authority = address.to_string();
    let headers = "Content-Type: multipart/form-data; boundary=openlens-boundary\r\n";
    let call = |method: &str, route: &str, headers: &str, data: &[u8]| {
        request(address, &authority, method, route, headers, data)
    };

    let bytes = std::fs::read(&source).unwrap();
    let (status, body) = call("POST", "/v1/search?async=true", headers, &upload(&bytes));
    assert_eq!(status, 202);
    let accepted = json(&body);
    let id = accepted["id"].as_u64().unwrap();
    let status_url = format!("/v1/search/{id}");
    assert_eq!(accepted["status_url"], status_url);
    let events_url = format!("{status_url}/events");
    let (status, body) = call("GET", &events_url, "", b"");
    assert_eq!(status, 200);
    let events = std::str::from_utf8(&body).unwrap();
    let queued = events.find(r#""state":"queued""#).unwrap();
    let running = events.find(r#""state":"running""#).unwrap();
    let finished = events.find(r#""state":"finished""#).unwrap();
    assert!(queued < running && running < finished);
    let (status, body) = call("GET", &events_url, "Last-Event-ID: 2\r\n", b"");
    assert_eq!(status, 200);
    let replay = std::str::from_utf8(&body).unwrap();
    assert!(!replay.contains(r#""state":"queued""#));
    assert!(!replay.contains(r#""state":"running""#));
    assert!(replay.contains(r#""state":"finished""#));
    assert_eq!(
        call("GET", &events_url, "Last-Event-ID: invalid\r\n", b"").0,
        400
    );

    let (status, body) = call("GET", &status_url, "", b"");
    assert_eq!(status, 200);
    let reported = json(&body);
    assert_eq!(reported["state"], "finished");
    assert_eq!(reported["result"]["status"], "match");
    assert_eq!(
        reported["result"]["matches"][0]["asset_id"],
        expected["matches"][0]["asset_id"]
    );
    assert!(reported["error"].is_null());
    assert_eq!(
        call(
            "DELETE",
            &status_url,
            "Origin: https://example.invalid\r\n",
            b""
        )
        .0,
        403
    );
    assert_eq!(call("DELETE", &status_url, "", b"").0, 204);
    assert_eq!(call("GET", &status_url, "", b"").0, 404);

    let (status, body) = call(
        "POST",
        "/v1/search?async=true",
        headers,
        &upload(b"invalid image"),
    );
    assert_eq!(status, 202);
    let failed = json(&body);
    let failed_url = failed["status_url"].as_str().unwrap();
    let (status, events) = call("GET", &format!("{failed_url}/events"), "", b"");
    assert_eq!(status, 200);
    assert!(
        std::str::from_utf8(&events)
            .unwrap()
            .contains(r#""state":"failed""#)
    );
    let (status, body) = call("GET", failed_url, "", b"");
    assert_eq!(status, 200);
    let (sync_status, sync_body) = call("POST", "/v1/search", headers, &upload(b"invalid image"));
    assert_eq!(sync_status, 422);
    assert_eq!(json(&sync_body)["error"]["code"], "invalid_search");
    let failed = json(&body);
    assert_eq!(failed["state"], "failed");
    assert!(failed["result"].is_null());
    assert_eq!(failed["error"], json(&sync_body)["error"]);
}

#[test]
fn lists_asset_occurrences_with_redacted_generation_checked_pages() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let sources = temp.path().join("private-folder");
    std::fs::create_dir(&sources).unwrap();
    let first = sources.join("alpha.png");
    let second = sources.join("bravo.png");
    let other = sources.join("private.png");
    RgbImage::from_pixel(32, 32, Rgb([65, 42, 110]))
        .save(&first)
        .unwrap();
    std::fs::copy(&first, &second).unwrap();
    std::fs::copy(&first, &other).unwrap();
    cli_json(&index, &["init"]);
    cli_json(&index, &["collection", "create", "private"]);
    for path in [&first, &second] {
        cli_json(&index, &["index", "add", path.to_str().unwrap()]);
    }
    let exact = cli_json(&index, &["search", first.to_str().unwrap()]);
    let id = exact["matches"][0]["asset_id"].as_str().unwrap();

    let (_daemon, address) = serve(&index);
    let host = address.to_string();
    let route = format!("/v1/assets/{id}/occurrences");
    let read = |path: &str| request(address, &host, "GET", path, "", &[]);

    let (status, body) = read(&format!("{route}?limit=1"));
    assert_eq!(status, 200);
    assert!(!String::from_utf8_lossy(&body).contains("private-folder"));
    let first_page = json(&body);
    assert_eq!(first_page["asset_id"], id);
    assert_eq!(first_page["collection"], "default");
    assert_eq!(first_page["occurrence_count"], 2);
    assert_eq!(first_page["next_offset"], 1);
    assert_eq!(first_page["occurrences"][0]["display_name"], "alpha.png");
    assert!(first_page["occurrences"][0]["observed_at"].is_string());
    let generation = first_page["generation"].as_i64().unwrap();

    let next = format!("{route}?limit=1&offset=1&generation={generation}");
    let (status, body) = read(&next);
    assert_eq!(status, 200);
    let second_page = json(&body);
    assert_eq!(second_page["generation"], generation);
    assert_eq!(second_page["occurrences"][0]["display_name"], "bravo.png");
    assert!(second_page["next_offset"].is_null());

    let (status, body) = read(&format!("{route}?offset=1"));
    assert_eq!(status, 400);
    assert_eq!(json(&body)["error"]["code"], "invalid_occurrence_request");
    let (status, body) = read(&format!("{route}?collection=private"));
    assert_eq!(status, 404);
    assert_eq!(json(&body)["error"]["code"], "asset_not_found");

    cli_json(
        &index,
        &[
            "index",
            "add",
            other.to_str().unwrap(),
            "--collection",
            "private",
        ],
    );
    let (status, body) = read(&next);
    assert_eq!(status, 409);
    assert_eq!(json(&body)["error"]["code"], "index_generation_changed");
    let (status, body) = read(&format!("{route}?collection=private"));
    assert_eq!(status, 200);
    let private = json(&body);
    assert_eq!(private["occurrence_count"], 1);
    assert_eq!(private["occurrences"][0]["display_name"], "private.png");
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
#[cfg(feature = "regions")]
fn partial_search_returns_scoped_alignment_from_uploaded_bytes() {
    use image::{GrayImage, Luma, imageops};

    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let source = temp.path().join("region-source.png");
    let query = temp.path().join("crop.png");
    let absent = temp.path().join("absent.png");
    let texture = |mut state: u32| {
        GrayImage::from_fn(320, 264, |_, _| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            Luma([state as u8])
        })
    };
    let pixels = texture(147);
    pixels.save(&source).unwrap();
    texture(771).save(&absent).unwrap();
    imageops::crop_imm(&pixels, 48, 37, 180, 160)
        .to_image()
        .save(&query)
        .unwrap();
    cli_json(&index, &["init"]);
    cli_json(&index, &["collection", "create", "private"]);
    cli_json(
        &index,
        &["index", "add", source.to_str().unwrap(), "--regions"],
    );
    let expected = cli_json(
        &index,
        &["search", query.to_str().unwrap(), "--intent", "partial"],
    );

    let (_daemon, address) = serve(&index);
    let host = address.to_string();
    let headers = format!(
        "Origin: http://{host}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: multipart/form-data; boundary=openlens-boundary\r\n"
    );
    let post = |path, image: &Path| {
        request(
            address,
            &host,
            "POST",
            path,
            &headers,
            &upload(&std::fs::read(image).unwrap()),
        )
    };
    let (status, body) = post("/v1/search?intent=partial", &query);
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let result = json(&body);
    assert_eq!(result["status"], "match");
    assert_eq!(result["intent"], "partial");
    assert_eq!(result["generation"], expected["generation"]);
    assert_eq!(result["matches"], serde_json::json!([]));
    let region = &result["regional"]["matches"][0];
    assert!(region.get("example_path").is_none());
    assert_eq!(region["display_name"], "region-source.png");
    assert_eq!(region["asset_id"], expected["matches"][0]["asset_id"]);
    assert_eq!(region["alignment"], expected["matches"][0]["alignment"]);
    assert_eq!(region["alignment"]["image_width"], 320);
    assert_eq!(region["alignment"]["image_height"], 264);
    assert_eq!(region["alignment"]["region_in"], "candidate");

    let (status, body) = post("/v1/search?intent=partial", &absent);
    assert_eq!(status, 200);
    assert_eq!(json(&body)["regional"]["status"], "no_verified_match");
    let (status, body) = post("/v1/search?intent=partial&collection=private", &query);
    assert_eq!(status, 200);
    let private = json(&body);
    assert_eq!(private["status"], "partial");
    assert_eq!(private["regional"]["status"], "regional_index_missing");
    assert_eq!(private["regional"]["matches"], serde_json::json!([]));
    assert_eq!(post("/v1/search?intent=partial&limit=101", &query).0, 400);
}

#[test]
fn combines_uploaded_images_with_scoped_and_redacted_evidence() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let sources = temp.path().join("source-directory-marker");
    std::fs::create_dir(&sources).unwrap();
    let front = sources.join("front.png");
    let side = sources.join("side.png");
    RgbImage::from_fn(40, 32, |x, y| Rgb([x as u8, y as u8, (x * y) as u8]))
        .save(&front)
        .unwrap();
    RgbImage::from_pixel(32, 40, Rgb([220, 110, 11]))
        .save(&side)
        .unwrap();
    let front_path = front.to_str().unwrap();
    let side_path = side.to_str().unwrap();
    cli_json(&index, &["init"]);
    cli_json(&index, &["collection", "create", "private"]);
    cli_json(&index, &["index", "add", front_path]);
    cli_json(
        &index,
        &["index", "add", side_path, "--collection", "private"],
    );
    let expected = cli_json(&index, &["search", front_path, "--with", side_path]);

    let (_daemon, address) = serve(&index);
    let host = address.to_string();
    let headers = format!(
        "Origin: http://{host}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: multipart/form-data; boundary=openlens-boundary\r\n"
    );
    let post = |path: &str, parts: &[&[u8]]| {
        let (status, body) = request(
            address,
            &host,
            "POST",
            path,
            &headers,
            &upload_images(parts),
        );
        (status, json(&body))
    };
    let front = std::fs::read(front).unwrap();
    let side = std::fs::read(side).unwrap();
    let inputs = [front.as_slice(), side.as_slice()];

    let (status, union) = post("/v1/search?combine=union", &inputs);
    assert_eq!(status, 200, "{union}");
    assert_eq!(union["generation"], expected["generation"]);
    assert_eq!(union["query_count"], 2);
    assert_eq!(union["combination"], "union");
    let groups = union["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["asset_id"], expected["groups"][0]["asset_id"]);
    assert_eq!(groups[0]["evidence"][0]["query"], 1);
    let occurrence = &groups[0]["evidence"][0]["result"]["occurrences"][0];
    assert_eq!(occurrence["display_name"], "front.png");
    assert!(occurrence.get("path").is_none());
    assert!(!union.to_string().contains("source-directory-marker"));

    let (status, result) = post("/v1/search?collection=private&combine=union", &inputs);
    assert_eq!(status, 200);
    assert_eq!(result["groups"][0]["evidence"][0]["query"], 2);
    assert_eq!(
        result["groups"][0]["evidence"][0]["result"]["occurrences"][0]["display_name"],
        "side.png"
    );

    let (status, result) = post("/v1/search?combine=intersection", &inputs);
    assert_eq!(status, 200);
    assert_eq!(result["status"], "no_match");
    assert!(result["groups"].as_array().unwrap().is_empty());
    let (status, result) = post("/v1/search?combine=intersection", &[&front, &front]);
    assert_eq!(status, 200);
    assert_eq!(result["groups"][0]["exact_queries"], 2);
    assert_eq!(result["groups"][0]["evidence"][1]["query"], 2);

    for (route, parts, code) in [
        ("/v1/search", inputs.as_slice(), "invalid_upload"),
        ("/v1/search?combine=union", &inputs[..1], "invalid_upload"),
        (
            "/v1/search?intent=partial&combine=union",
            &inputs[..],
            "invalid_options",
        ),
        ("/v1/search?combine=invalid", &inputs[..], "invalid_options"),
        (
            "/v1/search?combine=union",
            &[front.as_slice(); 9],
            "invalid_upload",
        ),
    ] {
        let (status, result) = post(route, parts);
        assert_eq!(status, 400, "{route}: {result}");
        assert_eq!(result["error"]["code"], code);
    }
    let large = vec![0; 16 * 1024 * 1024 + 1];
    let (status, result) = post("/v1/search?combine=union", &[&large, &large]);
    assert_eq!(status, 413);
    assert_eq!(result["error"]["code"], "upload_too_large");
}

#[test]
fn submits_a_local_manifest_and_reads_redacted_row_results_over_loopback() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let photo = temp.path().join("submitted.png");
    let manifest = temp.path().join("local-manifest.jsonl");
    RgbImage::from_pixel(32, 32, Rgb([21, 102, 176]))
        .save(&photo)
        .unwrap();
    std::fs::write(
        &manifest,
        "{\"path\":\"submitted.png\"}\n{\"path\":\"//example.invalid/media/unreadable.png\"}\n",
    )
    .unwrap();
    cli_json(&index, &["init"]);
    cli_json(&index, &["collection", "create", "photos"]);

    let (_daemon, address) = serve(&index);
    let host = address.to_string();
    let local = "Content-Type: application/json\r\n";
    let valid = serde_json::json!({"manifest": manifest, "collection": "photos"}).to_string();
    let post = |headers: &str, body: &str| {
        let (status, body) = request(
            address,
            &host,
            "POST",
            "/v1/ingest",
            headers,
            body.as_bytes(),
        );
        (status, json(&body))
    };
    assert_eq!(
        post(
            "Content-Type: application/json\r\nOrigin: https://example.invalid\r\n",
            &valid
        )
        .0,
        403
    );
    assert_eq!(post("", &valid).0, 415);
    assert_eq!(post(local, r#"{"manifest":7}"#).0, 400);
    assert_eq!(post(local, &" ".repeat(64 * 1024 + 1)).0, 413);
    assert_eq!(
        post(
            local,
            r#"{"manifest":"//example.invalid/share/manifest.jsonl"}"#
        )
        .0,
        422
    );
    assert_eq!(post(local, r#"{"manifest":"relative.jsonl"}"#).0, 422);
    let missing = serde_json::json!({"manifest":temp.path().join("missing.jsonl")}).to_string();
    assert_eq!(post(local, &missing).0, 422);
    assert_eq!(cli_json(&index, &["jobs", "list"]), serde_json::json!([]));

    let (status, accepted) = post(local, &valid);
    assert_eq!(status, 202, "{accepted}");
    let id = accepted["id"].as_i64().unwrap();
    let status_url = format!("/v1/jobs/{id}");
    assert_eq!(
        accepted,
        serde_json::json!({"id":id,"status_url":status_url})
    );
    let deadline = std::time::Instant::now() + HTTP_TIMEOUT;
    loop {
        let (status, body) = request(address, &host, "GET", &status_url, "", b"");
        assert_eq!(status, 200);
        let summary = json(&body);
        if summary["state"] == "finished" {
            assert_eq!(summary["rows_done"], 2);
            assert_eq!(summary["failed_rows"], 1);
            assert!(!String::from_utf8_lossy(&body).contains("local-manifest.jsonl"));
            break;
        }
        assert_eq!(summary["state"], "running", "{summary}");
        assert!(
            std::time::Instant::now() < deadline,
            "submitted ingest job did not finish"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let results_url = format!("{status_url}/results");
    let get = |route: &str| request(address, &host, "GET", route, "", b"");
    let (status, body) = get(&format!("{results_url}?limit=1"));
    assert_eq!(status, 200);
    let first = json(&body);
    assert_eq!(first["job_id"], id);
    assert_eq!(first["next_after"], 1);
    assert_eq!(
        first["rows"],
        serde_json::json!([{
            "line":1,"status":"ok","counts":{"indexed":1,"unchanged":0,"skipped":0,"failed":0}
        }])
    );
    let (status, body) = get(&format!("{results_url}?after=1&limit=1"));
    assert_eq!(status, 200);
    assert_eq!(
        json(&body),
        serde_json::json!({"job_id":id,"rows":[{"line":2,"status":"error"}],"next_after":null})
    );
    let (status, body) = get(&format!("{results_url}?after=2"));
    assert_eq!(status, 200);
    assert_eq!(json(&body)["rows"], serde_json::json!([]));
    assert_eq!(get(&format!("{results_url}?limit=0")).0, 400);
    assert_eq!(get(&format!("{results_url}?limit=101")).0, 400);
    assert_eq!(get(&format!("{results_url}?after=-1")).0, 400);
    assert_eq!(get("/v1/jobs/999/results").0, 404);

    let records = cli_json(&index, &["jobs", "results", &id.to_string()]);
    assert_eq!(records[0]["result"]["indexed"], 1);
    assert_eq!(records[1]["status"], "error");
    assert!(
        records[1]["error"]
            .as_str()
            .unwrap()
            .contains("absolute local filesystem path")
    );
    assert_eq!(
        cli_json(
            &index,
            &["search", photo.to_str().unwrap(), "--collection", "photos"]
        )["status"],
        "match"
    );
    assert_eq!(
        cli_json(&index, &["search", photo.to_str().unwrap()])["status"],
        "no_match"
    );
}

#[test]
fn resumes_an_interrupted_ingest_checkpoint_over_loopback() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let first = temp.path().join("first.png");
    let second = temp.path().join("second.png");
    let manifest = temp.path().join("manifest.jsonl");
    RgbImage::from_pixel(32, 32, Rgb([18, 90, 140]))
        .save(&first)
        .unwrap();
    RgbImage::from_pixel(32, 32, Rgb([160, 42, 11]))
        .save(&second)
        .unwrap();
    let prefix = "{\"path\":\"first.png\"}\n";
    std::fs::write(&manifest, format!("{prefix}{{\"path\":\"second.png\"}}\n")).unwrap();

    cli_json(&index, &["init"]);
    let mut writer = openlens_core::Index::open(&index).unwrap();
    let queued = writer
        .create_ingest_job(&manifest, "default", false)
        .unwrap();
    let (mut lease, _) = writer.begin_ingest_job(queued.id, false).unwrap();
    let report = lease.ingest(&first, "default", false).unwrap();
    assert_eq!(report.indexed, 1);
    let record = serde_json::json!({"line":1,"status":"ok","result":report});
    lease
        .checkpoint(
            1,
            u32::try_from(prefix.len()).unwrap(),
            &record.to_string(),
            false,
        )
        .unwrap();

    let (_daemon, address) = serve(&index);
    let authority = address.to_string();
    let route = format!("/v1/jobs/{}/resume", queued.id);
    let post = |route: &str, headers: &str| {
        let (status, body) = request(address, &authority, "POST", route, headers, b"");
        (status, json(&body))
    };
    let local = format!("Origin: http://{authority}\r\nSec-Fetch-Site: same-origin\r\n");
    assert_eq!(post("/v1/jobs/-1/resume", &local).0, 400);
    for _ in 0..16 {
        assert_eq!(post(&route, &local).0, 409);
        assert_eq!(post("/v1/jobs/999/resume", &local).0, 404);
    }
    drop(lease);
    drop(writer);

    assert_eq!(post(&route, "Origin: https://example.invalid\r\n").0, 403);
    assert_eq!(
        cli_json(&index, &["jobs", "list"])[0]["state"],
        "interrupted"
    );
    let (status, accepted) = post(&route, &local);
    assert_eq!(status, 202, "{accepted}");
    assert_eq!(accepted["id"], queued.id);
    assert_eq!(accepted["status_url"], format!("/v1/jobs/{}", queued.id));
    assert!(accepted.get("path").is_none());

    let deadline = std::time::Instant::now() + HTTP_TIMEOUT;
    loop {
        let (status, body) = request(
            address,
            &authority,
            "GET",
            accepted["status_url"].as_str().unwrap(),
            "",
            b"",
        );
        assert_eq!(status, 200);
        let job = json(&body);
        if job["state"] == "finished" {
            assert_eq!(job["rows_done"], 2);
            assert_eq!(job["failed_rows"], 0);
            break;
        }
        assert_eq!(job["state"], "running", "{job}");
        assert!(
            std::time::Instant::now() < deadline,
            "ingest worker did not finish"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let results = cli_json(&index, &["jobs", "results", &queued.id.to_string()]);
    assert_eq!(results.as_array().unwrap().len(), 2);
    assert_eq!(results[0], record);
    assert_eq!(results[1]["result"]["indexed"], 1);
    assert_eq!(
        cli_json(&index, &["search", second.to_str().unwrap()])["status"],
        "match"
    );
    assert_eq!(post(&route, &local).0, 409);
}

#[test]
fn reads_and_cancels_persistent_jobs_over_loopback() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let photo = temp.path().join("source.png");
    let manifest = temp.path().join("private-manifest-name.jsonl");
    RgbImage::from_pixel(32, 32, Rgb([10, 70, 150]))
        .save(&photo)
        .unwrap();
    std::fs::write(&manifest, "{\"path\":\"source.png\"}\n").unwrap();

    cli_json(&index, &["init"]);
    let mut writer = openlens_core::Index::open(&index).unwrap();
    let queued = writer
        .create_ingest_job(&manifest, "default", false)
        .unwrap();
    drop(writer);
    let (_daemon, address) = serve(&index);
    let authority = address.to_string();
    let get = |route: &str| {
        let (status, body) = request(address, &authority, "GET", route, "", b"");
        (status, json(&body))
    };
    let job = format!("/v1/jobs/{}", queued.id);
    let cancel = format!("{job}/cancel");
    let events = format!("{job}/events");
    let get_events =
        |route: &str, headers: &str| request(address, &authority, "GET", route, headers, b"");
    assert_eq!(get_events(&events, "Last-Event-ID: invalid\r\n").0, 400);
    assert_eq!(get_events("/v1/jobs/999/events", "").0, 404);
    assert_eq!(
        get_events(&events, "Origin: https://example.invalid\r\n").0,
        403
    );

    let (status, jobs) = get("/v1/jobs?limit=1");
    assert_eq!(status, 200);
    assert_eq!(jobs.as_array().unwrap().len(), 1);
    assert_eq!(jobs[0]["id"], queued.id);
    assert_eq!(jobs[0]["state"], "pending");
    assert_eq!(jobs[0]["rows_done"], 0);
    assert!(!jobs.to_string().contains("private-manifest-name"));
    assert!(jobs[0].get("manifest").is_none());
    assert_eq!(get(&job), (200, jobs[0].clone()));
    assert_eq!(get("/v1/jobs?limit=0").0, 400);
    assert_eq!(get("/v1/jobs/-1").1["error"]["code"], "invalid_job_id");
    assert_eq!(get("/v1/jobs/999").1["error"]["code"], "job_not_found");

    let (status, response) = request(
        address,
        &authority,
        "POST",
        &cancel,
        "Origin: https://example.invalid\r\n",
        b"",
    );
    assert_eq!(status, 403);
    assert_eq!(json(&response)["error"]["code"], "forbidden_origin");
    assert_eq!(get(&job).1["state"], "pending");

    let headers = format!("Origin: http://{authority}\r\nSec-Fetch-Site: same-origin\r\n");
    let post = |route: &str| {
        let (status, response) = request(address, &authority, "POST", route, &headers, b"");
        (status, json(&response))
    };
    let mut socket = TcpStream::connect_timeout(&address, HTTP_TIMEOUT).unwrap();
    socket.set_read_timeout(Some(HTTP_TIMEOUT)).unwrap();
    write!(
        socket,
        "GET {events} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut stream = BufReader::new(socket);
    let mut status_line = String::new();
    stream.read_line(&mut status_line).unwrap();
    assert!(status_line.starts_with("HTTP/1.1 200 "), "{status_line}");
    let (pending_cursor, pending) = read_ingest_event(&mut stream);
    assert_eq!(pending, jobs[0]);

    for _ in 0..2 {
        let (status, response) = post(&cancel);
        assert_eq!(status, 200);
        assert_eq!(response["state"], "cancelled");
        assert_eq!(response["cancel_requested"], true);
        assert_eq!(response["rows_done"], 0);
    }
    assert_eq!(post("/v1/jobs/999/cancel").0, 404);
    let (cancelled_cursor, cancelled) = read_ingest_event(&mut stream);
    assert_ne!(cancelled_cursor, pending_cursor);
    assert_eq!(cancelled["state"], "cancelled");
    assert_eq!(cancelled["cancel_requested"], true);
    assert_eq!(cancelled["rows_done"], 0);

    let result = cli_json(&index, &["jobs", "resume", &queued.id.to_string()]);
    assert_eq!(result[0]["status"], "ok");
    let (status, finished) = get(&job);
    assert_eq!(status, 200);
    assert_eq!(finished["state"], "finished");
    assert_eq!(finished["rows_done"], 1);
    assert_eq!(finished["failed_rows"], 0);
    assert_eq!(finished["cancel_requested"], false);
    let (status, body) = get_events(&events, &format!("Last-Event-ID: {cancelled_cursor}\r\n"));
    assert_eq!(status, 200);
    let (finished_cursor, event) = read_ingest_event(&mut body.as_slice());
    assert_ne!(finished_cursor, cancelled_cursor);
    assert_eq!(event, finished);
    let (status, body) = get_events(&events, &format!("Last-Event-ID: {finished_cursor}\r\n"));
    assert_eq!(status, 200);
    assert!(!String::from_utf8_lossy(&body).contains("data:"));
    assert_eq!(post(&cancel), (200, finished));
}

#[test]
fn creates_collections_through_the_loopback_api() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    cli_json(&index, &["init"]);
    let (_daemon, address) = serve(&index);
    let host = address.to_string();
    let route = "/v1/collections";
    let json_headers = "Content-Type: application/json\r\n";
    let post = |headers: &str, body: &[u8]| request(address, &host, "POST", route, headers, body);

    let initial_generation = cli_json(&index, &["index", "stats"])["generation"].clone();
    let unsafe_origin = format!("{json_headers}Origin: https://example.invalid\r\n");
    let (status, body) = post(&unsafe_origin, br#"{"name":"blocked"}"#);
    assert_eq!(status, 403);
    assert_eq!(json(&body)["error"]["code"], "forbidden_origin");

    let (status, body) = post(json_headers, br#"{"name":7}"#);
    assert_eq!(status, 400);
    assert_eq!(json(&body)["error"]["code"], "invalid_collection_request");

    let (status, body) = post("", br#"{"name":"blocked"}"#);
    assert_eq!(status, 415);
    assert_eq!(json(&body)["error"]["code"], "invalid_collection_request");

    let oversized = format!("{{\"name\":\"{}\"}}", "x".repeat(1024));
    let (status, body) = post(json_headers, oversized.as_bytes());
    assert_eq!(status, 413);
    assert_eq!(json(&body)["error"]["code"], "collection_request_too_large");

    let (status, body) = post(json_headers, br#"{"name":"two words"}"#);
    assert_eq!(status, 422);
    assert_eq!(json(&body)["error"]["code"], "invalid_collection_name");
    assert_eq!(
        cli_json(&index, &["index", "stats"])["generation"],
        initial_generation
    );

    let local = format!("{json_headers}Origin: http://{address}\r\n");
    let name = br#"{"name":"photos-2026"}"#;
    let (status, body) = post(&local, name);
    assert_eq!(status, 201);
    assert_eq!(
        json(&body),
        serde_json::json!({ "name": "photos-2026", "created": true })
    );
    let new_generation = cli_json(&index, &["index", "stats"])["generation"].clone();
    assert_ne!(new_generation, initial_generation);

    let (status, body) = post(&local, name);
    assert_eq!(status, 200);
    assert_eq!(
        json(&body),
        serde_json::json!({ "name": "photos-2026", "created": false })
    );
    assert_eq!(
        cli_json(&index, &["index", "stats"])["generation"],
        new_generation
    );

    let (status, body) = request(address, &host, "GET", route, "", &[]);
    assert_eq!(status, 200);
    assert_eq!(json(&body), serde_json::json!(["default", "photos-2026"]));
}

#[test]
fn verifies_the_local_index_without_changing_its_generation() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    cli_json(&index, &["init"]);
    cli_json(&index, &["collection", "create", "photos"]);
    let before = cli_json(&index, &["index", "stats"]);
    let expected = cli_json(&index, &["index", "verify"]);
    let (_daemon, address) = serve(&index);
    let host = address.to_string();
    let verify = |headers| request(address, &host, "POST", "/v1/index/verify", headers, b"");

    let (status, body) = verify("Origin: https://example.invalid\r\n");
    assert_eq!(status, 403);
    assert_eq!(json(&body)["error"]["code"], "forbidden_origin");
    let (status, body) = verify("");
    assert_eq!(status, 200);
    assert_eq!(json(&body), expected);
    assert_eq!(cli_json(&index, &["index", "stats"]), before);
}

#[cfg(feature = "regions")]
#[test]
fn reports_damaged_feature_segments_without_exposing_local_paths() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("private-test-index");
    let source = temp.path().join("source.png");
    let mut seed: u32 = 147;
    image::GrayImage::from_fn(320, 264, |_, _| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        image::Luma([seed as u8])
    })
    .save(&source)
    .unwrap();
    cli_json(&index, &["init"]);
    cli_json(
        &index,
        &["index", "add", source.to_str().unwrap(), "--regions"],
    );
    let (_daemon, address) = serve(&index);
    let host = address.to_string();
    let verify = || request(address, &host, "POST", "/v1/index/verify", "", b"");
    assert_eq!(verify().0, 200);

    let segment = std::fs::read_dir(index.join("regions-v1"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut bytes = std::fs::read(&segment).unwrap();
    bytes[0] ^= 1;
    std::fs::write(segment, bytes).unwrap();
    let (status, body) = verify();
    assert_eq!(status, 409);
    assert_eq!(json(&body)["error"]["code"], "index_integrity_failed");
    assert!(!String::from_utf8_lossy(&body).contains("private-test-index"));
}

#[test]
fn reads_scoped_collection_counts_over_loopback() {
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("index");
    let original = temp.path().join("original.png");
    let copy = temp.path().join("copy.png");
    RgbImage::from_fn(16, 16, |x, y| Rgb([x as u8, y as u8, (x * y) as u8]))
        .save(&original)
        .unwrap();
    std::fs::copy(&original, &copy).unwrap();

    cli_json(&index, &["init"]);
    cli_json(&index, &["collection", "create", "photos"]);
    cli_json(&index, &["collection", "create", "empty"]);
    for file in [&original, &copy] {
        cli_json(
            &index,
            &[
                "index",
                "add",
                file.to_str().unwrap(),
                "--collection",
                "photos",
            ],
        );
    }
    cli_json(&index, &["index", "add", original.to_str().unwrap()]);
    let generation = cli_json(&index, &["index", "stats"])["generation"].clone();

    let (_daemon, address) = serve(&index);
    let host = address.to_string();
    let get = |name, headers| {
        request(
            address,
            &host,
            "GET",
            &format!("/v1/collections/{name}/stats"),
            headers,
            &[],
        )
    };
    for (name, images, occurrences) in [("photos", 1, 2), ("default", 1, 1), ("empty", 0, 0)] {
        let (status, body) = get(name, "");
        assert_eq!(status, 200);
        assert_eq!(
            json(&body),
            serde_json::json!({
                "images": images, "occurrences": occurrences, "videos": 0, "video_frames": 0
            })
        );
    }
    let (status, body) = get("missing", "");
    assert_eq!(status, 404);
    assert_eq!(json(&body)["error"]["code"], "collection_not_found");
    let (status, body) = get("photos", "Origin: https://example.invalid\r\n");
    assert_eq!(status, 403);
    assert_eq!(json(&body)["error"]["code"], "forbidden_origin");
    assert_eq!(
        cli_json(&index, &["index", "stats"])["generation"],
        generation
    );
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
    assert_eq!(
        json(&body)["intents"]
            .as_array()
            .unwrap()
            .contains(&Value::from("partial")),
        cfg!(feature = "regions")
    );
    let (status, body) = get("/v1/openapi.yaml");
    assert_eq!(status, 200);
    assert!(std::str::from_utf8(&body).unwrap().contains("/v1/search:"));

    let image_bytes = std::fs::read(&image).unwrap();
    let headers = format!(
        "Origin: http://{authority}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: multipart/form-data; boundary=openlens-boundary\r\n"
    );
    let post =
        |path, data: &[u8]| request(address, &authority, "POST", path, &headers, &upload(data));
    if !cfg!(feature = "regions") {
        let (status, body) = post("/v1/search?intent=partial", &image_bytes);
        assert_eq!(status, 501);
        assert_eq!(json(&body)["error"]["code"], "regional_search_unavailable");
    }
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
