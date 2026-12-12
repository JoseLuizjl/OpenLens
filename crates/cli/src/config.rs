use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;
use serde::Deserialize;

use crate::CliError;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    index: Option<PathBuf>,
}

pub fn resolve_index(
    index_flag: Option<PathBuf>,
    config_flag: Option<&Path>,
) -> Result<PathBuf, CliError> {
    let dirs = ProjectDirs::from("org", "OpenLens", "OpenLens");
    let implicit_config = dirs
        .as_ref()
        .map(|dirs| dirs.config_dir().join("config.json"));
    let config = load_config(
        config_flag.or(implicit_config.as_deref()),
        config_flag.is_some(),
    )?;
    index_flag
        .or_else(|| env::var_os("OPENLENS_INDEX").map(PathBuf::from))
        .or(config.index)
        .or_else(|| dirs.map(|dirs| dirs.data_local_dir().join("index")))
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| {
            CliError::Configuration("set --index to a nonempty local index directory".into())
        })
}

fn load_config(path: Option<&Path>, explicit: bool) -> Result<FileConfig, CliError> {
    let Some(path) = path else {
        return Ok(FileConfig::default());
    };
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if !explicit && error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(FileConfig::default());
        }
        Err(error) => {
            return Err(CliError::Configuration(format!(
                "{}: {error}",
                path.display()
            )));
        }
    };
    let mut config: FileConfig = serde_json::from_slice(&bytes)
        .map_err(|error| CliError::Configuration(format!("{}: {error}", path.display())))?;
    if let Some(index) = &mut config.index
        && index.is_relative()
        && !index.as_os_str().is_empty()
    {
        *index = path.parent().unwrap_or(Path::new("")).join(&index);
    }
    Ok(config)
}
