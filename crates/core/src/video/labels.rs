use std::fmt;

use rusqlite::Row;
use serde::Serialize;

use crate::{Error, Result};

pub(crate) const VIDEO_LABEL_SCHEMA_VERSION: i64 = 8;

#[derive(Debug, Default, Serialize)]
pub struct VideoLabels {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
}

impl VideoLabels {
    pub(super) fn validate(&self) -> Result<()> {
        if self.episode == Some(0) {
            return Err(Error::InvalidInput("episode must be positive".into()));
        }
        if self.edition.as_ref().is_some_and(|edition| {
            edition.trim().is_empty()
                || edition.len() > 128
                || edition.chars().any(char::is_control)
        }) {
            return Err(Error::InvalidInput(
                "edition must contain 1 to 128 bytes of printable text".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn columns(version: i64) -> &'static str {
        if version >= VIDEO_LABEL_SCHEMA_VERSION {
            "v.season, v.episode, v.edition"
        } else {
            "NULL, NULL, NULL"
        }
    }

    pub(super) fn read(row: &Row<'_>, start: usize) -> rusqlite::Result<Self> {
        Ok(Self {
            season: row.get(start)?,
            episode: row.get(start + 1)?,
            edition: row.get(start + 2)?,
        })
    }
}

impl fmt::Display for VideoLabels {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(season) = self.season {
            write!(formatter, "  Season {season}")?;
        }
        if let Some(episode) = self.episode {
            write!(formatter, "  Episode {episode}")?;
        }
        if let Some(edition) = &self.edition {
            write!(formatter, "  {edition}")?;
        }
        Ok(())
    }
}
