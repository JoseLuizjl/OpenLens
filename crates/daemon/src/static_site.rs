use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use axum::body::Bytes;
use axum::extract::{Path as RoutePath, State};
use axum::http::{HeaderName, HeaderValue, header};
use axum::response::{IntoResponse, Response};

use crate::ApiState;
use crate::http_error::ApiError;

const MAX_BUNDLE_BYTES: usize = 8 * 1024 * 1024;
const MAX_ASSETS: usize = 128;
const CSP: HeaderValue = HeaderValue::from_static(
    "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' blob: data:; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'",
);

pub(crate) struct Site {
    index: Bytes,
    assets: BTreeMap<String, Asset>,
}

struct Asset {
    content_type: &'static str,
    bytes: Bytes,
}

impl Site {
    pub(crate) fn read(directory: &Path) -> io::Result<Self> {
        let directory = directory.canonicalize()?;
        let index = read_file(&directory.join("index.html"), MAX_BUNDLE_BYTES)?;
        let assets_directory = directory.join("assets");
        if !fs::symlink_metadata(&assets_directory)?.is_dir()
            || !assets_directory.canonicalize()?.starts_with(&directory)
        {
            return Err(io::Error::other(
                "web assets must be in a regular directory",
            ));
        }
        let mut budget = MAX_BUNDLE_BYTES - index.len();
        let mut assets = BTreeMap::new();
        for (position, entry) in fs::read_dir(assets_directory)?.enumerate() {
            if position >= MAX_ASSETS {
                return Err(io::Error::other("web bundle contains too many assets"));
            }
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let content_type = match name.rsplit_once('.').map(|(_, extension)| extension) {
                Some("js") => "text/javascript; charset=utf-8",
                Some("css") => "text/css; charset=utf-8",
                _ => continue,
            };
            if !entry.file_type()?.is_file() {
                return Err(io::Error::other("web assets must be regular files"));
            }
            let bytes = read_file(&entry.path(), budget)?;
            budget -= bytes.len();
            assets.insert(
                name,
                Asset {
                    content_type,
                    bytes,
                },
            );
        }
        if assets.is_empty() {
            return Err(io::Error::other(
                "web bundle has no JavaScript or CSS assets",
            ));
        }
        Ok(Self { index, assets })
    }
}

fn read_file(path: &Path, budget: usize) -> io::Result<Bytes> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::other("web bundle files must be regular files"));
    }
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > budget as u64 {
        return Err(io::Error::other("web bundle exceeds the size limit"));
    }
    let mut data = Vec::new();
    file.take(budget as u64 + 1).read_to_end(&mut data)?;
    if data.len() > budget {
        return Err(io::Error::other("web bundle exceeds the size limit"));
    }
    Ok(data.into())
}

pub(crate) async fn index(State(state): State<ApiState>) -> Result<Response, ApiError> {
    let site = state.site.as_ref().ok_or_else(ApiError::not_found)?;
    let mut response = (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        site.index.clone(),
    )
        .into_response();
    response
        .headers_mut()
        .insert(HeaderName::from_static("content-security-policy"), CSP);
    Ok(response)
}

pub(crate) async fn asset(
    State(state): State<ApiState>,
    RoutePath(name): RoutePath<String>,
) -> Result<Response, ApiError> {
    let asset = state
        .site
        .as_ref()
        .and_then(|site| site.assets.get(&name))
        .ok_or_else(ApiError::not_found)?;
    Ok((
        [(header::CONTENT_TYPE, asset.content_type)],
        asset.bytes.clone(),
    )
        .into_response())
}
