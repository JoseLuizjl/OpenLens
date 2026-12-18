use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;

pub(crate) struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: &'static str,
}

#[derive(Serialize)]
struct ErrorEnvelope {
    error: ErrorDetail,
}

#[derive(Clone, Copy, Serialize)]
pub(crate) struct ErrorDetail {
    code: &'static str,
    message: &'static str,
}

impl ApiError {
    pub(crate) fn new(status: StatusCode, code: &'static str, message: &'static str) -> Self {
        Self {
            status,
            code,
            message,
        }
    }

    pub(crate) fn message(&self) -> &'static str {
        self.message
    }

    pub(crate) fn detail(&self) -> ErrorDetail {
        ErrorDetail {
            code: self.code,
            message: self.message,
        }
    }

    pub(crate) fn index(error: openlens_core::Error) -> Self {
        use openlens_core::Error;
        match error {
            Error::InvalidInput(_) => Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_search",
                "Check the image file, collection name, and search options.",
            ),
            Error::Decode(_) | Error::Fingerprint(_) => Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_image",
                "The uploaded image could not be decoded or fingerprinted.",
            ),
            Error::InvalidIndex(_) | Error::Io { .. } | Error::Database(_) => {
                Self::index_unavailable()
            }
        }
    }

    pub(crate) fn index_unavailable() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "index_unavailable",
            "The local index could not complete this operation.",
        )
    }

    pub(crate) fn busy() -> Self {
        Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "The search workers are busy. Try again when a request finishes.",
        )
    }

    pub(crate) fn forbidden_origin() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "forbidden_origin",
            "Use the loopback address printed by OpenLens.",
        )
    }

    pub(crate) fn not_found() -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "This API route does not exist.",
        )
    }

    pub(crate) fn method_not_allowed() -> Self {
        Self::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "This API route does not accept the request method.",
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(ErrorEnvelope {
                error: self.detail(),
            }),
        )
            .into_response()
    }
}
