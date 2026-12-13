use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::Path;

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

use crate::{Error, Result};

const RULES_FILE: &str = ".openlensignore";
const MAX_RULE_BYTES: u64 = 64 * 1024;
const MAX_RULES: usize = 256;

pub(crate) struct IngestRules {
    all_paths: GlobSet,
    files: GlobSet,
}

impl IngestRules {
    pub(crate) fn load(root: &Path) -> Result<Self> {
        let path = root.join(RULES_FILE);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => {
                return Err(Error::InvalidInput(format!(
                    "{} must be a regular file",
                    path.display()
                )));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Ok(Self {
                    all_paths: GlobSet::empty(),
                    files: GlobSet::empty(),
                });
            }
            Err(error) => return Err(Error::io(&path, error)),
        }

        let resolved = fs::canonicalize(&path).map_err(|error| Error::io(&path, error))?;
        if resolved.parent() != Some(root) {
            return Err(Error::InvalidInput(format!(
                "{} resolves outside the ingest directory",
                path.display()
            )));
        }
        let mut content = String::new();
        File::open(&resolved)
            .map_err(|error| Error::io(&path, error))?
            .take(MAX_RULE_BYTES + 1)
            .read_to_string(&mut content)
            .map_err(|error| Error::io(&path, error))?;
        if content.len() as u64 > MAX_RULE_BYTES {
            return Err(Error::InvalidInput(format!(
                "{} exceeds the 64 KiB limit",
                path.display()
            )));
        }

        let mut all_paths = GlobSetBuilder::new();
        let mut files = GlobSetBuilder::new();
        let rules = content
            .lines()
            .enumerate()
            .map(|(index, rule)| (index + 1, rule.trim()))
            .filter(|(_, rule)| !rule.is_empty() && !rule.starts_with('#'));
        for (count, (line, rule)) in rules.enumerate() {
            let invalid = |message: &str| {
                Error::InvalidInput(format!("{}:{line}: {message}", path.display()))
            };
            if count == MAX_RULES {
                return Err(invalid("up to 256 ignore rules are supported"));
            }
            let pattern = rule.strip_suffix('/').unwrap_or(rule);
            if pattern.is_empty()
                || pattern.starts_with(['/', '!'])
                || pattern.contains('\\')
                || pattern.as_bytes().get(1) == Some(&b':')
                || pattern.split('/').any(|part| matches!(part, "." | ".."))
            {
                return Err(invalid(
                    "use a root-relative exclusion glob with / separators",
                ));
            }
            let glob = GlobBuilder::new(pattern)
                .literal_separator(true)
                .backslash_escape(false)
                .build()
                .map_err(|error| invalid(&error.to_string()))?;
            if !rule.ends_with('/') {
                files.add(glob.clone());
            }
            all_paths.add(glob);
        }

        let build = |builder: GlobSetBuilder| {
            builder.build().map_err(|error| {
                Error::InvalidInput(format!("cannot compile {}: {error}", path.display()))
            })
        };
        Ok(Self {
            all_paths: build(all_paths)?,
            files: build(files)?,
        })
    }

    pub(crate) fn excludes(&self, relative: &Path, directory: bool) -> bool {
        if directory {
            self.all_paths.is_match(relative)
        } else {
            self.files.is_match(relative)
        }
    }
}
