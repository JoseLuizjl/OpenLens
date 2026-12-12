use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use image::{DynamicImage, imageops::FilterType};
use ort::session::Session;
use ort::value::{Outlet, Tensor, TensorElementType, ValueType};
use serde::Serialize;

use crate::media::{MAX_PIXELS, MAX_SIDE, read_decoded_image};
use crate::models::{
    ImageLayout, ImageResize, ModelError, ModelManifest, ModelRegistry, Preprocessing, Provider,
    Tensor as TensorContract, TensorType,
};

const MAX_MODEL_BYTES: u64 = 512 * 1024 * 1024;
const MAX_EMBEDDING_DIMENSIONS: u32 = 65_536;
static RUNTIME_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);

#[derive(Debug, thiserror::Error)]
pub enum InferenceError {
    #[error(transparent)]
    Registry(#[from] ModelError),
    #[error(transparent)]
    Image(#[from] crate::Error),
    #[error("model is incompatible with the CPU image encoder: {0}")]
    Contract(String),
    #[error("ONNX Runtime: {0}")]
    Runtime(String),
}

pub struct OnnxImageEncoder {
    manifest: ModelManifest,
    session: Session,
}

#[derive(Debug, Serialize)]
pub struct ImageEmbedding {
    pub model_id: String,
    pub revision: String,
    pub representation_id: String,
    pub provider: Provider,
    pub embedding: Vec<f32>,
    pub elapsed_ms: f64,
}

impl OnnxImageEncoder {
    pub fn open(
        registry: &ModelRegistry,
        id: &str,
        revision: &str,
        runtime: &Path,
    ) -> Result<Self, InferenceError> {
        let (manifest, graph) = registry.read_verified_artifact(id, revision, MAX_MODEL_BYTES)?;
        validate_supported_manifest(&manifest)?;
        initialize_runtime(runtime)?;
        let mut session_builder = Session::builder()
            .map_err(runtime_error)?
            .with_intra_threads(1)
            .map_err(runtime_error)?
            .with_inter_threads(1)
            .map_err(runtime_error)?
            .with_parallel_execution(false)
            .map_err(runtime_error)?;
        let session = session_builder
            .commit_from_memory(&graph)
            .map_err(runtime_error)?;
        let ([input], [output]) = (session.inputs(), session.outputs()) else {
            return Err(contract("expected one graph input and one graph output"));
        };
        if !outlet_matches(input, &manifest.inputs[0]) || !outlet_matches(output, &manifest.output)
        {
            return Err(contract(
                "graph tensor names, types, or dimensions disagree with the manifest",
            ));
        }
        Ok(Self { manifest, session })
    }

    pub fn encode(&mut self, path: &Path) -> Result<ImageEmbedding, InferenceError> {
        let start = Instant::now();
        let image = read_decoded_image(path)?;
        let embedding = self.encode_pixels(&image)?;
        Ok(ImageEmbedding {
            model_id: self.manifest.id.clone(),
            revision: self.manifest.revision.clone(),
            representation_id: self.manifest.representation.id.clone(),
            provider: Provider::Cpu,
            embedding,
            elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
        })
    }

    pub(crate) fn manifest(&self) -> &ModelManifest {
        &self.manifest
    }

    pub(crate) fn encode_pixels(
        &mut self,
        image: &DynamicImage,
    ) -> Result<Vec<f32>, InferenceError> {
        let (shape, values) = image_tensor(image, &self.manifest.preprocessing)?;
        let tensor = Tensor::from_array((shape, values)).map_err(runtime_error)?;
        let outputs = self
            .session
            .run(ort::inputs![self.manifest.inputs[0].name.as_str() => tensor])
            .map_err(runtime_error)?;
        let (shape, values) = outputs
            .get(&self.manifest.output.name)
            .ok_or_else(|| contract("graph returned no embedding tensor"))?
            .try_extract_tensor::<f32>()
            .map_err(runtime_error)?;
        let dimensions =
            self.manifest.output.shape[1].expect("validated fixed embedding dimension");
        if **shape != [1, i64::from(dimensions)] || values.iter().any(|value| !value.is_finite()) {
            return Err(contract("embedding dimensions or values are invalid"));
        }
        if self.manifest.representation.unit_normalized {
            let norm = values
                .iter()
                .map(|value| f64::from(*value).powi(2))
                .sum::<f64>()
                .sqrt();
            if (norm - 1.0).abs() > 1e-3 {
                return Err(contract("embedding violates the declared unit norm"));
            }
        }
        Ok(values.to_vec())
    }
}

fn initialize_runtime(path: &Path) -> Result<(), InferenceError> {
    let absolute = fs::canonicalize(path)
        .map_err(|error| runtime_error(format!("{}: {error}", path.display())))?;
    let mut selected = RUNTIME_PATH
        .lock()
        .map_err(|_| runtime_error("runtime selection lock failed"))?;
    if let Some(current) = &*selected {
        return if current == &absolute {
            Ok(())
        } else {
            Err(runtime_error(
                "this process already selected a different runtime library",
            ))
        };
    }
    if !ort::init_from(&absolute)
        .map_err(runtime_error)?
        .with_telemetry(false)
        .commit()
    {
        return Err(runtime_error(
            "an ONNX Runtime configuration is already active",
        ));
    }
    *selected = Some(absolute);
    Ok(())
}

fn validate_supported_manifest(manifest: &ModelManifest) -> Result<(), InferenceError> {
    let Preprocessing::Image { width, height, .. } = manifest.preprocessing else {
        return Err(contract("only image preprocessing is supported"));
    };
    if width > MAX_SIDE || height > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(contract(
            "preprocessing dimensions exceed the image allocation limits",
        ));
    }
    if manifest.output.shape[1].is_some_and(|dimensions| dimensions > MAX_EMBEDDING_DIMENSIONS) {
        return Err(contract("embedding dimension exceeds 65,536"));
    }
    let supports_batch = |tensor: &TensorContract| {
        tensor.dtype == TensorType::Float32 && matches!(tensor.shape[0], None | Some(1))
    };
    if !manifest.providers.contains(&Provider::Cpu)
        || !supports_batch(&manifest.inputs[0])
        || !supports_batch(&manifest.output)
    {
        return Err(contract(
            "requires a CPU provider and float32 tensors that accept batch size one",
        ));
    }
    Ok(())
}

fn outlet_matches(outlet: &Outlet, expected: &TensorContract) -> bool {
    let ValueType::Tensor { ty, shape, .. } = outlet.dtype() else {
        return false;
    };
    outlet.name() == expected.name
        && *ty == TensorElementType::Float32
        && shape.len() == expected.shape.len()
        && shape
            .iter()
            .zip(&expected.shape)
            .all(|(&actual, declared)| {
                declared.map_or(actual == -1, |dim| actual == i64::from(dim))
            })
}

fn image_tensor(
    image: &DynamicImage,
    preprocessing: &Preprocessing,
) -> Result<([usize; 4], Vec<f32>), InferenceError> {
    let Preprocessing::Image {
        width,
        height,
        layout,
        resize,
        mean,
        std,
        ..
    } = *preprocessing
    else {
        return Err(contract("expected an image preprocessing contract"));
    };
    let rgb = image.to_rgb8();
    let image = match resize {
        ImageResize::BilinearStretch => DynamicImage::ImageRgb8(rgb)
            .resize_exact(width, height, FilterType::Triangle)
            .into_rgb8(),
        ImageResize::BicubicCenterCrop => DynamicImage::ImageRgb8(rgb)
            .resize_to_fill(width, height, FilterType::CatmullRom)
            .into_rgb8(),
        ImageResize::PillowBilinearStretch => {
            crate::pillow_resize::bilinear_stretch(&rgb, width, height)
        }
        ImageResize::PillowBicubicCenterCrop => {
            crate::pillow_resize::bicubic_center_crop(&rgb, width, height)
        }
    };
    let pixels = image.as_raw().as_chunks::<3>().0;
    let mut samples = Vec::with_capacity(image.as_raw().len());
    let normalize = |pixel: &[u8; 3], channel: usize| {
        (f32::from(pixel[channel]) / 255.0 - mean[channel]) / std[channel]
    };
    let shape = match layout {
        ImageLayout::Nchw => {
            for channel in 0..3 {
                samples.extend(pixels.iter().map(|pixel| normalize(pixel, channel)));
            }
            [1, 3, height as usize, width as usize]
        }
        ImageLayout::Nhwc => {
            for pixel in pixels {
                samples.extend((0..3).map(|channel| normalize(pixel, channel)));
            }
            [1, height as usize, width as usize, 3]
        }
    };
    if samples.iter().any(|value| !value.is_finite()) {
        return Err(contract("preprocessing produced non-finite input values"));
    }
    Ok((shape, samples))
}

fn contract(reason: impl Into<String>) -> InferenceError {
    InferenceError::Contract(reason.into())
}

fn runtime_error(error: impl std::fmt::Display) -> InferenceError {
    InferenceError::Runtime(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    #[test]
    fn center_crop_packs_nhwc_and_applies_normalization() {
        let image = DynamicImage::ImageRgb8(RgbImage::from_fn(4, 2, |x, _| {
            Rgb(match x {
                1 => [255, 0, 0],
                2 => [0, 0, 255],
                _ => [0, 255, 0],
            })
        }));
        let (shape, values) = image_tensor(
            &image,
            &Preprocessing::Image {
                version: "v1".into(),
                width: 2,
                height: 2,
                layout: ImageLayout::Nhwc,
                resize: ImageResize::BicubicCenterCrop,
                mean: [0.5; 3],
                std: [0.5; 3],
            },
        )
        .unwrap();
        assert_eq!(shape, [1, 2, 2, 3]);
        assert_eq!(
            values,
            [
                1.0, -1.0, -1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0, -1.0, -1.0, 1.0
            ]
        );
    }
}
