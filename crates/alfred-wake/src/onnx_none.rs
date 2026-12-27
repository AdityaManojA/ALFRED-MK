//! In place of onnx.rs on a Mac with an Intel processor: there is no ready-made onnxruntime for it.
use std::path::Path;

use alfred_core::{AlfredError, Res};

pub struct Model;

impl Model {
    pub fn load(_path: &Path) -> Res<Self> {
        Err(AlfredError::internal("the wake word and voice profile need a Mac with Apple silicon"))
    }
    pub fn run(&mut self, _shape: &[usize], _data: Vec<f32>) -> Res<Vec<f32>> {
        Err(AlfredError::unsupported())
    }
}
