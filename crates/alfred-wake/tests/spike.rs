//! Proof that ort runs every model and agrees with Python's onnxruntime (values printed by it).
#![cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
use std::sync::LazyLock;

use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;

/// One environment per process.
static ENV: LazyLock<Environment> =
    LazyLock::new(|| ort::init().with_telemetry(false).build().expect("onnxruntime did not start"));

fn run(model: &str, shape: &[usize], fill: f32) -> (Vec<i64>, f32) {
    let path = format!("{}/../../models/{model}", env!("CARGO_MANIFEST_DIR"));
    let builder = Session::builder(&ENV).unwrap();
    let mut session = builder.with_intra_threads(1).unwrap().commit_from_file(path).unwrap();
    let input = Tensor::from_array((shape.to_vec(), vec![fill; shape.iter().product()])).unwrap();
    let out = session.run(ort::inputs![input]).unwrap();
    let (shape, data) = out[0].try_extract_tensor::<f32>().unwrap();
    (shape.to_vec(), data[0])
}

#[test]
fn every_model_runs_and_equals_python() {
    for (model, input, output, zeros, halves) in [
        ("melspectrogram.onnx", &[1, 1760][..], &[1, 1, 8, 32][..], -99.99999, -7.952227),
        ("embedding_model.onnx", &[1, 76, 32, 1], &[1, 1, 1, 96], -4.005818, -4.598443),
        ("alfred.onnx", &[1, 16, 96], &[1, 1], 0.239982, 0.837092),
        ("speaker_verifier.onnx", &[1, 100, 80], &[1, 512], 1.404866, 1.358869),
    ] {
        for (fill, want) in [(0.0, zeros), (0.5, halves)] {
            let (shape, got) = run(model, input, fill);
            assert_eq!(shape, output, "{model}");
            assert!((got - want).abs() < 1e-3, "{model} on {fill}: {got}, Python says {want}");
        }
    }
}
