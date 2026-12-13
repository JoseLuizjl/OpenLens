#![cfg(feature = "onnx")]

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use image::{Rgb, RgbImage};
use serde_json::{Value, json};

const GRAPH: &[u8] = include_bytes!("../../../fixtures/onnx/flatten.onnx");
const MANIFEST: &str = include_str!("../../../fixtures/onnx/flatten.json");

#[test]
#[ignore = "requires the local CPU library named by OPENLENS_TEST_ONNX_RUNTIME"]
fn pillow_profiles_match_reference_rgb_through_onnx() {
    let runtime = PathBuf::from(std::env::var_os("OPENLENS_TEST_ONNX_RUNTIME").unwrap());
    let sandbox = tempfile::tempdir().unwrap();
    let index = sandbox.path().join("index");
    let artifact = sandbox.path().join("flatten.onnx");
    let manifest = sandbox.path().join("model.json");
    let image = sandbox.path().join("query.png");
    fs::write(&artifact, GRAPH).unwrap();
    let golden: Vec<Value> =
        serde_json::from_str(include_str!("../../../fixtures/onnx/pillow_resize.json")).unwrap();
    let mut metadata: Value = serde_json::from_str(MANIFEST).unwrap();

    let models = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_openlens"))
            .arg("--index")
            .arg(&index)
            .args(["--offline", "--format", "json", "models"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };

    for (case, field, profile, revision) in [
        (
            &golden[1],
            "bilinear",
            "pillow_bilinear_stretch",
            "pillow-bilinear",
        ),
        (
            &golden[3],
            "bicubic",
            "pillow_bicubic_center_crop",
            "pillow-bicubic",
        ),
    ] {
        let [width, height]: [u32; 2] = serde_json::from_value(case["source"].clone()).unwrap();
        let pixels: Vec<u8> = serde_json::from_value(case["pixels"].clone()).unwrap();
        RgbImage::from_raw(width, height, pixels)
            .unwrap()
            .save(&image)
            .unwrap();
        metadata["revision"] = json!(revision);
        metadata["preprocessing"]["resize"] = json!(profile);
        metadata["preprocessing"]["version"] = json!(revision);
        fs::write(&manifest, serde_json::to_vec(&metadata).unwrap()).unwrap();
        models(&[
            "install",
            "--manifest",
            manifest.to_str().unwrap(),
            "--artifact",
            artifact.to_str().unwrap(),
        ]);
        let encoded = models(&[
            "embed",
            "fixture-flatten",
            "--revision",
            revision,
            "--image",
            image.to_str().unwrap(),
            "--runtime",
            runtime.to_str().unwrap(),
        ]);
        let values: Vec<f32> = serde_json::from_value(encoded["embedding"].clone()).unwrap();
        let reference: Vec<u8> = serde_json::from_value(case[field].clone()).unwrap();
        let expected: Vec<_> = (0..3)
            .flat_map(|channel| {
                reference
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(move |pixel| f32::from(pixel[channel]) / 255.0)
            })
            .collect();
        assert_eq!(values, expected, "{profile}");
    }
}

#[test]
#[ignore = "requires the local CPU library named by OPENLENS_TEST_ONNX_RUNTIME"]
fn exact_vectors_survive_restart_and_respect_collection_and_model_revision() {
    let runtime = PathBuf::from(std::env::var_os("OPENLENS_TEST_ONNX_RUNTIME").unwrap());
    let sandbox = tempfile::tempdir().unwrap();
    let index = sandbox.path().join("index");
    let artifact = sandbox.path().join("flatten.onnx");
    let manifest = sandbox.path().join("model.json");
    let photos = sandbox.path().join("photos");
    let query = sandbox.path().join("query.png");
    fs::create_dir_all(photos.join("nested")).unwrap();
    fs::write(&artifact, GRAPH).unwrap();
    let mut metadata: Value = serde_json::from_str(MANIFEST).unwrap();
    fs::write(&manifest, MANIFEST).unwrap();

    let dim_red = photos.join("dim-red.png");
    for (path, color) in [
        (query.clone(), [255, 0, 0]),
        (dim_red.clone(), [128, 0, 0]),
        (photos.join("yellow.png"), [255, 255, 0]),
        (photos.join("nested/purple.png"), [255, 0, 255]),
    ] {
        RgbImage::from_pixel(2, 2, Rgb(color)).save(path).unwrap();
    }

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
    let model = [
        "--model",
        "fixture-flatten",
        "--revision",
        "v1",
        "--runtime",
        runtime.to_str().unwrap(),
    ];
    let mut add = vec!["index", "add", photos.to_str().unwrap(), "--recursive"];
    add.extend(model);
    #[cfg(feature = "regions")]
    add.push("--regions");
    assert_eq!(success(&add)["indexed"], 3);
    let generation = success(&["index", "stats"])["generation"].clone();
    assert_eq!(success(&add)["unchanged"], 3);
    assert_eq!(success(&["index", "stats"])["generation"], generation);

    let mut private_add = vec![
        "index",
        "add",
        query.to_str().unwrap(),
        "--collection",
        "private",
    ];
    private_add.extend(model);
    assert_eq!(success(&private_add)["indexed"], 1);
    let mut search = vec![
        "search",
        query.to_str().unwrap(),
        "--intent",
        "vector",
        "--limit",
        "3",
    ];
    search.extend(model);
    let result = success(&search);
    assert_eq!(result["metric"], "euclidean");
    assert_eq!(result["score_direction"], "lower_is_closer");
    assert_eq!(result["vectors_scanned"], 3);
    let hits = result["candidates"].as_array().unwrap();
    assert!(
        hits[0]["example_path"]
            .as_str()
            .unwrap()
            .ends_with("dim-red.png")
    );
    assert!((hits[0]["score"].as_f64().unwrap() - 254.0 / 255.0).abs() < 1e-6);
    assert_eq!(hits[1]["score"], 2.0);
    assert_eq!(hits[2]["score"], 2.0);
    assert!(hits[1]["asset_id"].as_str() < hits[2]["asset_id"].as_str());
    assert_eq!(hits[0]["verification"], "unverified");
    assert!(hits[0]["confidence"].is_null());
    let mut limited = search.clone();
    let limit = limited.iter().position(|arg| *arg == "--limit").unwrap();
    limited[limit + 1] = "2";
    let top_two = success(&limited);
    assert_eq!(top_two["candidates"].as_array().unwrap(), &hits[..2]);
    assert_eq!(top_two["vectors_scanned"], 3);

    let mut private_search = search.clone();
    private_search.extend(["--collection", "private"]);
    let visible = success(&private_search);
    assert_eq!(visible["vectors_scanned"], 1);
    assert_eq!(visible["candidates"][0]["score"], 0.0);

    metadata["revision"] = json!("v2");
    fs::write(&manifest, serde_json::to_vec(&metadata).unwrap()).unwrap();
    success(&install);
    let mut incompatible = search.clone();
    let revision = incompatible
        .iter()
        .position(|arg| *arg == "--revision")
        .unwrap();
    incompatible[revision + 1] = "v2";
    let different_revision = success(&incompatible);
    assert_eq!(different_revision["status"], "no_candidates");
    assert_eq!(different_revision["vectors_scanned"], 0);

    #[cfg(feature = "ann")]
    let (build, approximate) = {
        let build = [
            "index",
            "build-ann",
            "--model",
            "fixture-flatten",
            "--revision",
            "v1",
        ];
        let mut approximate = limited.clone();
        approximate.extend(["--backend", "ann"]);
        let missing = invoke(&approximate);
        assert_eq!(missing.status.code(), Some(4));
        assert!(String::from_utf8_lossy(&missing.stderr).contains("no ANN snapshot"));
        assert_eq!(success(&build)["nodes"], 3);
        let got = success(&approximate);
        assert_eq!(got["backend"], "ann");
        assert_eq!(got["candidates"], top_two["candidates"]);

        let mut missing_revision = incompatible.clone();
        missing_revision.extend(["--backend", "ann"]);
        assert_eq!(invoke(&missing_revision).status.code(), Some(4));

        let mut private_ann = approximate.clone();
        private_ann.extend(["--collection", "private"]);
        assert_eq!(invoke(&private_ann).status.code(), Some(4));
        let mut private_build = build.to_vec();
        private_build.extend(["--collection", "private"]);
        assert_eq!(success(&private_build)["nodes"], 1);
        assert_eq!(success(&private_ann)["candidates"], visible["candidates"]);
        (build, approximate)
    };

    RgbImage::from_pixel(2, 2, Rgb([0, 0, 255]))
        .save(&dim_red)
        .unwrap();
    success(&["index", "add", dim_red.to_str().unwrap()]);
    assert_eq!(success(&search)["vectors_scanned"], 2);
    assert_eq!(success(&["index", "verify"])["integrity"], "ok");
    #[cfg(feature = "ann")]
    {
        let stale = invoke(&approximate);
        assert_eq!(stale.status.code(), Some(4));
        assert!(String::from_utf8_lossy(&stale.stderr).contains("snapshot is stale"));
        assert_eq!(success(&build)["nodes"], 2);
        assert_eq!(
            success(&approximate)["candidates"],
            success(&limited)["candidates"]
        );
        assert_eq!(success(&["index", "verify"])["integrity"], "ok");
        for graph in fs::read_dir(index.join("ann-v1")).unwrap() {
            let path = graph.unwrap().path();
            let mut bytes = fs::read(&path).unwrap();
            bytes[0] ^= 1;
            fs::write(path, bytes).unwrap();
        }
        for failed in [invoke(&approximate), invoke(&["index", "verify"])] {
            assert_eq!(failed.status.code(), Some(4));
            assert!(String::from_utf8_lossy(&failed.stderr).contains("checksum"));
        }
        let quarantine = sandbox.path().join("quarantine");
        fs::create_dir(&quarantine).unwrap();
        for graph in fs::read_dir(index.join("ann-v1")).unwrap() {
            let graph = graph.unwrap();
            fs::rename(graph.path(), quarantine.join(graph.file_name())).unwrap();
        }
        success(&build);
        let mut private_build = build.to_vec();
        private_build.extend(["--collection", "private"]);
        success(&private_build);
        assert_eq!(
            success(&approximate)["candidates"],
            success(&limited)["candidates"]
        );
        assert_eq!(success(&["index", "verify"])["integrity"], "ok");
    }
    let backup = sandbox.path().join("backup");
    let restored = sandbox.path().join("restored");
    let exported = success(&["index", "export", backup.to_str().unwrap()]);
    assert!(exported["files"].as_u64().unwrap() > 1);
    let restored_json = |args: &[&str]| -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_openlens"))
            .arg("--index")
            .arg(&restored)
            .args(["--offline", "--format", "json"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    };
    assert_eq!(
        restored_json(&["index", "import", backup.to_str().unwrap()]),
        exported
    );
    assert_eq!(restored_json(&["index", "verify"])["integrity"], "ok");
    fs::write(&manifest, MANIFEST).unwrap();
    restored_json(&install);
    assert_eq!(
        restored_json(&search)["candidates"],
        success(&search)["candidates"]
    );
    #[cfg(feature = "ann")]
    assert_eq!(
        restored_json(&approximate)["candidates"],
        success(&approximate)["candidates"]
    );

    for record in fs::read_dir(index.join("vectors-v1")).unwrap() {
        let path = record.unwrap().path();
        let mut bytes = fs::read(&path).unwrap();
        bytes[0] ^= 1;
        fs::write(path, bytes).unwrap();
    }
    for failed in [invoke(&search), invoke(&["index", "verify"])] {
        assert_eq!(failed.status.code(), Some(4));
        assert!(String::from_utf8_lossy(&failed.stderr).contains("checksum"));
    }
}

#[test]
#[ignore = "requires the local CPU library named by OPENLENS_TEST_ONNX_RUNTIME"]
fn registered_graph_encodes_real_image_pixels() {
    let runtime = PathBuf::from(std::env::var_os("OPENLENS_TEST_ONNX_RUNTIME").unwrap());
    let sandbox = tempfile::tempdir().unwrap();
    let index = sandbox.path().join("index");
    let artifact = sandbox.path().join("flatten.onnx");
    let manifest = sandbox.path().join("model.json");
    let image = sandbox.path().join("query.png");
    fs::write(&artifact, GRAPH).unwrap();
    let mut metadata: Value = serde_json::from_str(MANIFEST).unwrap();
    fs::write(&manifest, MANIFEST).unwrap();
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

#[test]
#[ignore = "requires the local CPU library named by OPENLENS_TEST_ONNX_RUNTIME"]
fn visual_intents_use_only_their_purpose_and_collection() {
    let runtime = PathBuf::from(std::env::var_os("OPENLENS_TEST_ONNX_RUNTIME").unwrap());
    let sandbox = tempfile::tempdir().unwrap();
    let index = sandbox.path().join("index");
    let artifact = sandbox.path().join("flatten.onnx");
    let manifest = sandbox.path().join("model.json");
    let first = sandbox.path().join("first.png");
    let second = sandbox.path().join("second.png");
    let private = sandbox.path().join("private.png");
    fs::write(&artifact, GRAPH).unwrap();
    RgbImage::from_pixel(32, 24, Rgb([200, 30, 12]))
        .save(&first)
        .unwrap();
    RgbImage::from_pixel(32, 24, Rgb([16, 21, 218]))
        .save(&second)
        .unwrap();
    RgbImage::from_pixel(32, 24, Rgb([33, 210, 51]))
        .save(&private)
        .unwrap();

    let process = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_openlens"))
            .arg("--index")
            .arg(&index)
            .args(["--offline", "--format", "json"])
            .args(args)
            .output()
            .unwrap()
    };
    let cli = |args: &[&str]| {
        let output = process(args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let encoder = |revision: &str| {
        vec![
            "--model".to_owned(),
            "fixture-flatten".to_owned(),
            "--revision".to_owned(),
            revision.to_owned(),
            "--runtime".to_owned(),
            runtime.to_str().unwrap().to_owned(),
        ]
    };
    let model_command = |args: &[&str], revision: &str| {
        let encoder_args = encoder(revision);
        let mut full = args.to_vec();
        full.extend(encoder_args.iter().map(String::as_str));
        cli(&full)
    };

    cli(&["init"]);
    cli(&["collection", "create", "private"]);
    let mut metadata: Value = serde_json::from_str(MANIFEST).unwrap();
    for purpose in ["semantic", "instance"] {
        metadata["revision"] = json!(purpose);
        metadata["representation"]["purpose"] = json!(purpose);
        fs::write(&manifest, serde_json::to_vec(&metadata).unwrap()).unwrap();
        cli(&[
            "models",
            "install",
            "--manifest",
            manifest.to_str().unwrap(),
            "--artifact",
            artifact.to_str().unwrap(),
        ]);
    }
    let first_path = first.to_str().unwrap();
    let second_path = second.to_str().unwrap();
    let private_path = private.to_str().unwrap();
    for path in [first_path, second_path] {
        model_command(&["index", "add", path], "semantic");
    }
    model_command(
        &["index", "add", private_path, "--collection", "private"],
        "instance",
    );

    let exact = cli(&["search", first_path]);
    let asset = &exact["matches"][0]["asset_id"];
    let similar = model_command(&["search", first_path, "--intent", "similar"], "semantic");
    assert_eq!(similar["intent"], "similar");
    assert_eq!(similar["match_type"], "semantic_similarity");
    assert_eq!(similar["revision"], "semantic");
    assert_eq!(similar["candidates"].as_array().unwrap().len(), 2);
    assert_eq!(similar["candidates"][0]["asset_id"], *asset);
    assert_eq!(similar["candidates"][0]["verification"], "unverified");
    assert!(similar["candidates"][0]["confidence"].is_null());
    let generic = model_command(&["search", first_path, "--intent", "vector"], "semantic");
    assert_eq!(similar["candidates"], generic["candidates"]);
    assert!(generic.get("match_type").is_none());

    let instance = model_command(
        &[
            "search",
            second_path,
            "--intent",
            "instance",
            "--collection",
            "private",
        ],
        "instance",
    );
    assert_eq!(instance["intent"], "instance");
    assert_eq!(instance["match_type"], "instance_candidate");
    assert_eq!(instance["revision"], "instance");
    assert_eq!(instance["candidates"].as_array().unwrap().len(), 1);
    let private_exact = cli(&["search", private_path, "--collection", "private"]);
    assert_eq!(
        instance["candidates"][0]["asset_id"],
        private_exact["matches"][0]["asset_id"]
    );
    let outside = model_command(
        &["search", private_path, "--intent", "instance"],
        "instance",
    );
    assert_eq!(outside["status"], "no_candidates");

    let wrong = encoder("instance");
    let mut args = vec!["search", first_path, "--intent", "similar"];
    args.extend(wrong.iter().map(String::as_str));
    let rejected = process(&args);
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("semantic representation purpose"));
    assert!(
        !process(&["search", first_path, "--intent", "instance"])
            .status
            .success()
    );

    if cfg!(feature = "ann") {
        cli(&[
            "index",
            "build-ann",
            "--model",
            "fixture-flatten",
            "--revision",
            "semantic",
        ]);
        let ann = model_command(
            &[
                "search",
                first_path,
                "--intent",
                "similar",
                "--backend",
                "ann",
            ],
            "semantic",
        );
        assert_eq!(ann["backend"], "ann");
        assert_eq!(ann["candidates"], similar["candidates"]);
    }
}
