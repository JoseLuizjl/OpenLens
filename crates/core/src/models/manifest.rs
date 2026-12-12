use serde::{Deserialize, Serialize};

use super::ModelError;

const MANIFEST_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModelManifest {
    pub schema_version: u32,
    pub id: String,
    pub revision: String,
    pub architecture: String,
    pub license: String,
    pub artifact: Artifact,
    pub providers: Vec<Provider>,
    pub inputs: Vec<Tensor>,
    pub output: Tensor,
    pub representation: Representation,
    pub preprocessing: Preprocessing,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub format: ArtifactFormat,
    pub size_bytes: u64,
    pub sha256: String,
    pub source: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactFormat {
    Onnx,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Cpu,
    Cuda,
    Directml,
    Coreml,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Tensor {
    pub name: String,
    pub dtype: TensorType,
    pub shape: Vec<Option<u32>>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TensorType {
    Float32,
    Float16,
    Int32,
    Int64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Representation {
    pub id: String,
    pub metric: Metric,
    pub unit_normalized: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<RepresentationPurpose>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepresentationPurpose {
    Copy,
    Instance,
    Semantic,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Metric {
    Cosine,
    Dot,
    Euclidean,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Preprocessing {
    Image {
        version: String,
        width: u32,
        height: u32,
        layout: ImageLayout,
        resize: ImageResize,
        mean: [f32; 3],
        std: [f32; 3],
    },
    Text {
        version: String,
        tokenizer: String,
        max_tokens: u32,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageLayout {
    Nchw,
    Nhwc,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageResize {
    BilinearStretch,
    BicubicCenterCrop,
    PillowBilinearStretch,
    PillowBicubicCenterCrop,
}

impl ModelManifest {
    pub(super) fn validate(&self) -> Result<(), ModelError> {
        if self.schema_version != MANIFEST_VERSION {
            return Err(invalid(format!(
                "unsupported model manifest version {}",
                self.schema_version
            )));
        }
        validate_component(&self.id)?;
        validate_component(&self.revision)?;
        validate_component(&self.representation.id)?;
        if !valid_description(&self.architecture) || !valid_description(&self.license) {
            return Err(invalid(
                "architecture and license must contain printable text",
            ));
        }
        if self.artifact.size_bytes == 0
            || self.artifact.sha256.len() != 64
            || !self
                .artifact
                .sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(invalid(
                "artifact requires a nonzero size and lowercase SHA-256 digest",
            ));
        }
        if self
            .artifact
            .source
            .as_ref()
            .is_some_and(|source| !valid_description(source))
        {
            return Err(invalid("artifact source must contain printable text"));
        }
        if self.providers.is_empty() {
            return Err(invalid("manifest must declare an execution provider"));
        }
        for (i, input) in self.inputs.iter().enumerate() {
            input.validate()?;
            if self.inputs[..i]
                .iter()
                .any(|other| other.name == input.name)
            {
                return Err(invalid("model input tensor names must be unique"));
            }
        }
        self.output.validate()?;
        if !matches!(self.output.dtype, TensorType::Float32 | TensorType::Float16)
            || !matches!(self.output.shape.as_slice(), [_, Some(_)])
        {
            return Err(invalid(
                "embedding output must have floating-point shape [batch, dimensions]",
            ));
        }
        let mut batches = self
            .inputs
            .iter()
            .chain([&self.output])
            .filter_map(|tensor| tensor.shape[0]);
        if let Some(fixed) = batches.next()
            && batches.any(|batch| batch != fixed)
        {
            return Err(invalid(
                "fixed input and output batch dimensions must agree",
            ));
        }
        self.validate_preprocessing()
    }

    fn validate_preprocessing(&self) -> Result<(), ModelError> {
        match &self.preprocessing {
            Preprocessing::Image {
                version,
                width,
                height,
                layout,
                mean,
                std,
                ..
            } => {
                validate_component(version)?;
                let expected = match layout {
                    ImageLayout::Nchw => [Some(3), Some(*height), Some(*width)],
                    ImageLayout::Nhwc => [Some(*height), Some(*width), Some(3)],
                };
                if let [input] = self.inputs.as_slice()
                    && matches!(input.dtype, TensorType::Float32 | TensorType::Float16)
                    && input.shape.get(1..) == Some(expected.as_slice())
                    && mean.iter().all(|value| value.is_finite())
                    && std.iter().all(|value| value.is_finite() && *value > 0.0)
                {
                    return Ok(());
                }
                Err(invalid(
                    "image preprocessing must match one floating-point RGB input and have finite normalization parameters",
                ))
            }
            Preprocessing::Text {
                version,
                tokenizer,
                max_tokens,
            } => {
                validate_component(version)?;
                if *max_tokens == 0 || !valid_description(tokenizer) || self.inputs.is_empty()
                    || self.inputs.iter().any(|input| {
                        !matches!(input.dtype, TensorType::Int32 | TensorType::Int64)
                            || !matches!(input.shape.as_slice(), [_, Some(tokens)] if tokens == max_tokens)
                    })
                {
                    return Err(invalid("text preprocessing requires a tokenizer and integer inputs shaped [batch, max_tokens]"));
                }
                Ok(())
            }
        }
    }
}

impl Tensor {
    fn validate(&self) -> Result<(), ModelError> {
        if !valid_description(&self.name)
            || self.shape.is_empty()
            || self.shape.len() > 8
            || self.shape.contains(&Some(0))
            || self.shape.iter().skip(1).any(Option::is_none)
        {
            return Err(invalid(
                "tensor requires a name and positive dimensions with dynamic batching allowed on the first axis",
            ));
        }
        Ok(())
    }
}

pub(super) fn validate_component(value: &str) -> Result<(), ModelError> {
    if value.len() <= 64
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        && !value.ends_with('.')
    {
        return Ok(());
    }
    Err(invalid(
        "identifiers and revisions must be 1–64 ASCII letters, digits, hyphens, underscores, or interior dots",
    ))
}

fn valid_description(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 2048 && !value.chars().any(char::is_control)
}

fn invalid(message: impl Into<String>) -> ModelError {
    ModelError::Manifest(message.into())
}
