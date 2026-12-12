#![cfg(feature = "onnx")]

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use image::{Rgb, RgbImage};
use serde_json::{Value, json};

#[test]
#[ignore = "requires the local CPU library named by OPENLENS_TEST_ONNX_RUNTIME"]
fn registered_graph_encodes_real_image_pixels() {
    let runtime = PathBuf::from(std::env::var_os("OPENLENS_TEST_ONNX_RUNTIME").unwrap());
    let sandbox = tempfile::tempdir().unwrap();
    let index = sandbox.path().join("index");
    let artifact = sandbox.path().join("flatten.onnx");
    let manifest = sandbox.path().join("model.json");
    let image = sandbox.path().join("query.png");
    fs::write(
        &artifact,
        include_bytes!("../../../fixtures/onnx/flatten.onnx"),
    )
    .unwrap();
    let mut metadata = json!({
        "schema_version": 1,
        "id": "fixture-flatten",
        "revision": "v1",
        "architecture": "ONNX Flatten",
        "license": "MIT",
        "artifact": {
            "format": "onnx",
            "size_bytes": 118,
            "sha256": "caec3455b39102a81a6d6a7db8dc7a15c4a45ae6a6718d375d716aa7d75e6784"
        },
        "providers": ["cpu"],
        "inputs": [{"name": "pixels", "dtype": "float32", "shape": [1, 3, 2, 2]}],
        "output": {"name": "embedding", "dtype": "float32", "shape": [1, 12]},
        "representation": {"id": "fixture-rgb-v1", "metric": "dot", "unit_normalized": false},
        "preprocessing": {"kind": "image", "version": "rgb-0-1-v1", "width": 2, "height": 2,
            "layout": "nchw", "resize": "bilinear_stretch", "mean": [0, 0, 0], "std": [1, 1, 1]}
    });
    fs::write(&manifest, serde_json::to_vec(&metadata).unwrap()).unwrap();
    RgbImage::from_fn(2, 2, |x, y| {
        Rgb(match (x, y) {
            (0, 0) => [255, 0, 0],
            (1, 0) => [0, 255, 0],
            (0, 1) => [0, 0, 255],
            _ => [255, 255, 255],
        })
    })
    .save(&image)
    .unwrap();

    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_openlens"))
            .arg("--index")
            .arg(&index)
            .args(["--offline", "--format", "json", "models"])
            .args(args)
            .output()
            .unwrap()
    };
    let install = invoke(&[
        "install",
        "--manifest",
        manifest.to_str().unwrap(),
        "--artifact",
        artifact.to_str().unwrap(),
    ]);
    assert!(
        install.status.success(),
        "{}",
        String::from_utf8_lossy(&install.stderr)
    );
    let args = [
        "embed",
        "fixture-flatten",
        "--revision",
        "v1",
        "--image",
        image.to_str().unwrap(),
        "--runtime",
        runtime.to_str().unwrap(),
    ];
    let encoded = invoke(&args);
    assert!(
        encoded.status.success(),
        "{}",
        String::from_utf8_lossy(&encoded.stderr)
    );
    let result: Value = serde_json::from_slice(&encoded.stdout).unwrap();
    assert_eq!(result["provider"], "cpu");
    assert_eq!(result["representation_id"], "fixture-rgb-v1");
    assert_eq!(
        result["embedding"],
        json!([1.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0])
    );

    metadata["output"]["shape"][1] = json!(13);
    let stored_manifest = index.join("models/model-fixture-flatten/rev-v1/manifest.json");
    fs::write(stored_manifest, serde_json::to_vec(&metadata).unwrap()).unwrap();
    let incompatible = invoke(&args);
    assert_eq!(incompatible.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&incompatible.stderr).contains("graph tensor"));
}
