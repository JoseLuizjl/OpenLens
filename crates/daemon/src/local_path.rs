use std::path::Path;

use openlens_core::Error;

pub(crate) fn validate_local_path(path: &Path) -> openlens_core::Result<()> {
    #[cfg(windows)]
    let local = matches!(
        path.components().next(),
        Some(std::path::Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))
    );
    #[cfg(not(windows))]
    let local = !path.as_os_str().to_string_lossy().starts_with("//");

    if path.is_absolute() && local {
        Ok(())
    } else {
        Err(Error::InvalidInput(
            "this operation requires an absolute local filesystem path".into(),
        ))
    }
}
