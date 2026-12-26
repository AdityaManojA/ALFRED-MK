//! The one onnxruntime environment and the sessions.
use std::path::Path;
use std::sync::LazyLock;

use alfred_core::{AlfredError, Res};
use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;

/// One environment per process: onnxruntime allows no second one.
static ENV: LazyLock<Result<Environment, String>> =
    LazyLock::new(|| ort::init().with_telemetry(false).build().map_err(|e| e.to_string()));

fn bad(e: impl std::fmt::Display) -> AlfredError {
    AlfredError::internal(e.to_string())
}

/// A loaded model with one input and one output, both f32.
pub struct Model(Session);

impl Model {
    pub fn load(path: &Path) -> Res<Self> {
        if !path.is_file() {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            return Err(bad(format!("{name} is missing")));
        }
        let env = ENV.as_ref().map_err(bad)?;
        let builder = Session::builder(env).map_err(bad)?;
        let mut builder = builder.with_intra_threads(1).map_err(bad)?;
        builder.commit_from_file(path).map(Self).map_err(bad)
    }

    /// The first output, flattened.
    pub fn run(&mut self, shape: &[usize], data: Vec<f32>) -> Res<Vec<f32>> {
        let input = Tensor::from_array((shape.to_vec(), data)).map_err(bad)?;
        let out = self.0.run(ort::inputs![input]).map_err(bad)?;
        let first = out.values().next().ok_or_else(|| bad("the model has no output"))?;
        first.try_extract_tensor::<f32>().map(|(_, data)| data.to_vec()).map_err(bad)
    }
}
