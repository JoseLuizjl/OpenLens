use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

const SHA256_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

#[cfg(not(feature = "onnx"))]
#[test]
fn inference_reports_optional_build_support() {
    let sandbox = tempfile::tempdir().unwrap();
    let output = invoke(
        sandbox.path(),
        &[
            "embed",
            "fixture",
            "--revision",
            "v1",
            "--image",
            "query.png",
            "--runtime",
            "onnxruntime.dll",
        ],
    );
    assert_eq!(output.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--features onnx"));
}

fn invoke(index: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_openlens"))
        .arg("--index")
        .arg(index)
        .args(["--offline", "--format", "json", "models"])
        .args(args)
        .output()
        .unwrap()
}

fn success(index: &Path, args: &[&str]) -> Value {
    let output = invoke(index, args);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    serde_json::from_slice(&output.stdout).unwrap()
}

fn manifest() -> Value {
    json!({
        "schema_version": 1,
        "id": "checksum-test",
        "revision": "v1",
        "architecture": "synthetic fixture",
        "license": "CC0-1.0",
        "artifact": {"format": "onnx", "size_bytes": 3, "sha256": SHA256_ABC},
        "providers": ["cpu"],
        "inputs": [{"name": "pixels", "dtype": "float32", "shape": [null, 3, 8, 8]}],
        "output": {"name": "embedding", "dtype": "float32", "shape": [null, 12]},
        "representation": {"id": "test-space-v1", "metric": "cosine", "unit_normalized": true},
        "preprocessing": {"kind": "image", "version": "v1", "width": 8, "height": 8,
            "layout": "nchw", "resize": "bilinear_stretch", "mean": [0, 0, 0], "std": [1, 1, 1]}
    })
}

fn write_manifest(directory: &Path, value: &Value) -> PathBuf {
    let path = directory.join("fixture.json");
    fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
    path
}

#[test]
fn download_requires_network_opt_in_and_respects_offline_mode() {
    let sandbox = tempfile::tempdir().unwrap();
    let index = sandbox.path().join("index");
    let mut metadata = manifest();
    metadata["artifact"]["source"] = json!("https://127.0.0.1/artifact.onnx");
    let manifest = write_manifest(sandbox.path(), &metadata);
    let path = manifest.to_str().unwrap();
    let args = ["download", "--manifest", path];
    let allowed = ["download", "--manifest", path, "--allow-network"];
    let request = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_openlens"))
            .arg("--index")
            .arg(&index)
            .arg("models")
            .args(args)
            .output()
            .unwrap()
    };

    let no_opt_in = request(&args);
    assert_eq!(no_opt_in.status.code(), Some(5));
    assert!(String::from_utf8_lossy(&no_opt_in.stderr).contains("require --allow-network"));
    let offline = invoke(&index, &allowed);
    assert_eq!(offline.status.code(), Some(5));
    assert!(String::from_utf8_lossy(&offline.stderr).contains("disabled by --offline"));

    let explicit = request(&allowed);
    if cfg!(feature = "model-download") {
        assert_eq!(explicit.status.code(), Some(5));
        assert!(String::from_utf8_lossy(&explicit.stderr).contains("is not a public address"));
    } else {
        assert_eq!(explicit.status.code(), Some(3));
        assert!(String::from_utf8_lossy(&explicit.stderr).contains("--features model-download"));
    }
    assert_eq!(success(&index, &["list"]), json!([]));
}

#[test]
fn verified_local_install_persists_across_processes() {
    let sandbox = tempfile::tempdir().unwrap();
    let index = sandbox.path().join("index");
    let manifest = write_manifest(sandbox.path(), &manifest());
    // The registry fixture tests checksums and publication without executing a model.
    let artifact = sandbox.path().join("checksum-fixture.bin");
    fs::write(&artifact, b"abc").unwrap();

    let verify = ["verify", "checksum-test", "--revision", "v1"];
    let install = [
        "install",
        "--manifest",
        manifest.to_str().unwrap(),
        "--artifact",
        artifact.to_str().unwrap(),
    ];
    assert_eq!(invoke(&index, &verify).status.code(), Some(3));
    assert_eq!(success(&index, &["list"]), json!([]));
    let installed = success(&index, &install);
    assert_eq!(installed["artifact"]["sha256"], SHA256_ABC);
    assert_eq!(success(&index, &verify), installed);
    assert_eq!(success(&index, &install), installed);
    assert_eq!(success(&index, &["list"]), json!([installed]));

    let stored = index.join("models/model-checksum-test/rev-v1/model.onnx");
    assert_eq!(fs::read(&stored).unwrap(), b"abc");
    fs::write(&stored, b"bbc").unwrap();
    let tampered = invoke(&index, &verify);
    assert_eq!(tampered.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&tampered.stderr).contains("SHA-256"));
}

#[test]
fn bad_import_leaves_no_published_revision_and_can_be_retried() {
    let sandbox = tempfile::tempdir().unwrap();
    let index = sandbox.path().join("index");
    let mut value = manifest();
    value["inputs"][0]["shape"][2] = json!(9);
    let manifest_path = write_manifest(sandbox.path(), &value);
    let artifact = sandbox.path().join("fixture.bin");
    fs::write(&artifact, b"abcd").unwrap();
    let install = [
        "install",
        "--manifest",
        manifest_path.to_str().unwrap(),
        "--artifact",
        artifact.to_str().unwrap(),
    ];

    let bad_shape = invoke(&index, &install);
    assert_eq!(bad_shape.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad_shape.stderr).contains("preprocessing"));
    value = manifest();
    value["revision"] = json!("../outside");
    write_manifest(sandbox.path(), &value);
    assert_eq!(invoke(&index, &install).status.code(), Some(2));

    value = manifest();
    write_manifest(sandbox.path(), &value);
    let wrong_size = invoke(&index, &install);
    assert_eq!(wrong_size.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&wrong_size.stderr).contains("declared size"));
    assert_eq!(success(&index, &["list"]), json!([]));
    fs::write(&artifact, b"abc").unwrap();
    let installed = success(&index, &install);

    value["architecture"] = json!("different architecture");
    write_manifest(sandbox.path(), &value);
    let conflict = invoke(&index, &install);
    assert_eq!(conflict.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("different manifest"));
    assert_eq!(
        success(&index, &["verify", "checksum-test", "--revision", "v1"]),
        installed
    );
}
