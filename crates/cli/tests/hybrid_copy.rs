#![cfg(feature = "onnx")]

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use image::{Rgb, RgbImage};
use serde_json::Value;

#[test]
#[ignore = "requires the local CPU library named by OPENLENS_TEST_ONNX_RUNTIME"]
fn hybrid_copy_keeps_evidence_and_rejects_identity_without_verification() {
    let runtime = PathBuf::from(std::env::var_os("OPENLENS_TEST_ONNX_RUNTIME").unwrap());
    let scratch = tempfile::tempdir().unwrap();
    let index = scratch.path().join("index");
    let artifact = scratch.path().join("flatten.onnx");
    let manifest = scratch.path().join("model.json");
    fs::write(
        &artifact,
        include_bytes!("../../../fixtures/onnx/flatten.onnx"),
    )
    .unwrap();
    let mut metadata: Value =
        serde_json::from_str(include_str!("../../../fixtures/onnx/flatten.json")).unwrap();
    metadata["representation"]["purpose"] = "copy".into();
    fs::write(&manifest, serde_json::to_vec(&metadata).unwrap()).unwrap();

    let original = scratch.path().join("original.png");
    let altered = scratch.path().join("altered.png");
    let distractor = scratch.path().join("unrelated.png");
    let absent = scratch.path().join("absent.png");
    let mut texture = RgbImage::from_fn(128, 128, |x, y| {
        let red = (x * y + 7 * y) as u8;
        let green = (x * 3 + y * y) as u8;
        let blue = (x * x + y * 13) as u8;
        Rgb([red, green, blue])
    });
    texture.save(&original).unwrap();
    texture.put_pixel(64, 64, Rgb([11, 12, 13]));
    texture.save(&altered).unwrap();
    RgbImage::from_pixel(128, 128, Rgb([255, 249, 1]))
        .save(&distractor)
        .unwrap();
    RgbImage::from_pixel(128, 128, Rgb([0, 45, 255]))
        .save(&absent)
        .unwrap();

    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_openlens"))
            .arg("--index")
            .arg(&index)
            .args(["--offline", "--format", "json"])
            .args(args)
            .output()
            .unwrap()
    };
    let success = |args: &[&str]| -> Value {
        let output = invoke(args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let install = [
        "models",
        "install",
        "--manifest",
        manifest.to_str().unwrap(),
        "--artifact",
        artifact.to_str().unwrap(),
    ];
    success(&install);
    success(&["init"]);
    success(&["collection", "create", "private"]);
    success(&["collection", "create", "unencoded"]);
    let encoder = [
        "--model",
        "fixture-flatten",
        "--revision",
        "v1",
        "--runtime",
        runtime.to_str().unwrap(),
    ];
    let mut add = vec!["index", "add", original.to_str().unwrap()];
    add.extend(encoder);
    assert_eq!(success(&add)["indexed"], 1);
    add[2] = distractor.to_str().unwrap();
    assert_eq!(success(&add)["indexed"], 1);
    let mut private = vec![
        "index",
        "add",
        altered.to_str().unwrap(),
        "--collection",
        "private",
    ];
    private.extend(encoder);
    assert_eq!(success(&private)["indexed"], 1);
    success(&[
        "index",
        "add",
        absent.to_str().unwrap(),
        "--collection",
        "unencoded",
    ]);

    let search = |path: &str, scope: &str| {
        let mut args = vec!["search", path, "--intent", "copy", "--collection", scope];
        args.extend(encoder);
        success(&args)
    };
    let exact = search(original.to_str().unwrap(), "default");
    assert_eq!(exact["status"], "match", "{exact}");
    assert!(exact["vector_route"].is_null());
    let asset = &exact["matches"][0]["asset_id"];

    let hybrid = search(altered.to_str().unwrap(), "default");
    assert_eq!(hybrid["status"], "partial", "{hybrid}");
    assert_eq!(hybrid["generation"], exact["generation"]);
    assert!(hybrid["matches"].as_array().unwrap().is_empty());
    assert_eq!(hybrid["vector_route"]["vectors_scanned"], 2);
    assert_eq!(hybrid["vector_route"]["score_direction"], "lower_is_closer");
    let related = hybrid["related"].as_array().unwrap();
    assert_eq!(related.len(), 2);
    let hit = &related[0];
    assert_eq!(&hit["asset_id"], asset);
    assert_eq!(hit["perceptual"]["rank"], 1);
    assert_eq!(hit["vector"]["rank"], 1);
    assert!((hit["rank_score"].as_f64().unwrap() - 2.0 / 61.0).abs() < 1e-12);
    assert!(hit["confidence"].is_null());
    assert_eq!(hit["verification"], "unverified");
    assert!(related[1]["perceptual"].is_null());
    assert_eq!(related[1]["vector"]["rank"], 2);

    #[cfg(feature = "ann")]
    {
        success(&[
            "index",
            "build-ann",
            "--model",
            "fixture-flatten",
            "--revision",
            "v1",
        ]);
        let mut args = vec![
            "search",
            altered.to_str().unwrap(),
            "--intent",
            "copy",
            "--backend",
            "ann",
        ];
        args.extend(encoder);
        let ann = success(&args);
        assert_eq!(ann["generation"], hybrid["generation"]);
        assert_eq!(ann["vector_route"]["backend"], "ann");
        assert_eq!(ann["related"], hybrid["related"]);
    }

    let rejected = search(absent.to_str().unwrap(), "default");
    assert_eq!(rejected["status"], "partial");
    assert!(rejected["matches"].as_array().unwrap().is_empty());
    assert!(rejected["related"][0]["perceptual"].is_null());
    assert!(rejected["related"][0]["confidence"].is_null());

    let empty = search(altered.to_str().unwrap(), "unencoded");
    assert!(empty["related"].as_array().unwrap().is_empty());
    assert_eq!(empty["vector_route"]["vectors_scanned"], 0);
    assert!(
        empty["degraded_capabilities"][0]
            .as_str()
            .unwrap()
            .contains("no vectors")
    );

    metadata["revision"] = "semantic-v1".into();
    metadata["representation"]["purpose"] = "semantic".into();
    fs::write(&manifest, serde_json::to_vec(&metadata).unwrap()).unwrap();
    success(&install);
    let wrong_model = invoke(&[
        "search",
        altered.to_str().unwrap(),
        "--intent",
        "copy",
        "--model",
        "fixture-flatten",
        "--revision",
        "semantic-v1",
        "--runtime",
        runtime.to_str().unwrap(),
    ]);
    assert_eq!(wrong_model.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&wrong_model.stderr).contains("purpose = copy"));
}
