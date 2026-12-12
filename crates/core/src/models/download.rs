use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::io::{self, Read};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::blocking::{Client, Response};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{StatusCode, Url, header, redirect};
use robotstxt::DefaultMatcher;

use super::{ModelError, ModelManifest, ModelRegistry, check_stream, read_manifest};

const AGENT: &str = "OpenLens";
const MAX_REDIRECTS: usize = 5;
const MAX_ROBOTS_BYTES: u64 = 512 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_BUDGET: Duration = Duration::from_secs(300);

impl ModelRegistry {
    pub fn download(&self, manifest_path: &Path) -> Result<ModelManifest, ModelError> {
        let manifest = read_manifest(manifest_path)?;
        let source = manifest.artifact.source.as_deref().ok_or_else(|| {
            ModelError::Manifest("model download requires artifact.source".into())
        })?;
        let source = Url::parse(source).map_err(|_| network("invalid artifact URL"))?;
        validate_destination(&source)?;
        if source.query().is_some() || source.fragment().is_some() {
            return Err(network("manifest URLs must omit queries and fragments"));
        }
        self.install_with(manifest, |manifest, destination, artifact| {
            let fetch = Fetch::new()?;
            let body = fetch.artifact(source, manifest.artifact.size_bytes)?;
            check_stream(
                manifest,
                body,
                |error| {
                    if error.kind() == io::ErrorKind::TimedOut {
                        network("artifact read timed out")
                    } else {
                        network("could not read the HTTPS response")
                    }
                },
                Some((destination, artifact)),
            )
        })
    }
}

struct Fetch {
    client: Client,
    deadline: Instant,
}

impl Fetch {
    fn new() -> Result<Self, ModelError> {
        let client = Client::builder()
            .https_only(true)
            .no_proxy()
            .referer(false)
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .dns_resolver(Arc::new(PublicResolver))
            .redirect(redirect::Policy::none())
            .user_agent(concat!("OpenLens/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| network("could not initialize the HTTPS client"))?;
        Ok(Self {
            client,
            deadline: Instant::now() + DOWNLOAD_BUDGET,
        })
    }

    fn request(&self, url: &Url) -> Result<Response, ModelError> {
        validate_destination(url)?;
        let time = self.deadline.saturating_duration_since(Instant::now());
        if time.is_zero() {
            return Err(network("download deadline expired"));
        }
        self.client
            .get(url.clone())
            .timeout(time.min(REQUEST_TIMEOUT))
            .send()
            .map_err(|error| {
                if error.is_timeout() {
                    network("HTTPS request timed out")
                } else if error.is_connect() {
                    network("could not connect to a public HTTPS destination")
                } else {
                    network("HTTPS request failed")
                }
            })
    }

    fn artifact(&self, mut url: Url, expected: u64) -> Result<Body, ModelError> {
        let mut policies = HashMap::new();
        for hop in 0..=MAX_REDIRECTS {
            validate_destination(&url)?;
            let rules = match policies.entry(url.origin().ascii_serialization()) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => entry.insert(self.robots(&url)?),
            };
            permits(rules, &url)?;
            let response = self.request(&url)?;
            if response.status().is_redirection() {
                url = redirect_target(&url, response.headers(), hop)?;
                continue;
            }
            if response.status() != StatusCode::OK {
                return Err(network(format!(
                    "artifact server returned HTTP {}",
                    response.status().as_u16()
                )));
            }
            if response
                .content_length()
                .is_some_and(|size| size != expected)
            {
                return Err(ModelError::Integrity(format!(
                    "HTTPS response length differs from declared {expected} bytes"
                )));
            }
            return Ok(Body {
                response,
                deadline: self.deadline,
            });
        }
        Err(network("artifact exceeded the redirect limit"))
    }

    fn robots(&self, origin: &Url) -> Result<String, ModelError> {
        let mut url = origin.clone();
        url.set_path("/robots.txt");
        url.set_query(None);
        url.set_fragment(None);
        for hop in 0..=MAX_REDIRECTS {
            let response = self.request(&url)?;
            match response.status() {
                status if status.is_redirection() => {
                    url = redirect_target(&url, response.headers(), hop)?
                }
                StatusCode::NOT_FOUND | StatusCode::GONE => return Ok(String::new()),
                StatusCode::OK => {
                    let body = Body {
                        response,
                        deadline: self.deadline,
                    };
                    let mut rules = Vec::new();
                    body.take(MAX_ROBOTS_BYTES + 1)
                        .read_to_end(&mut rules)
                        .map_err(|_| network("could not read robots.txt"))?;
                    if rules.len() as u64 > MAX_ROBOTS_BYTES {
                        return Err(network("robots.txt exceeds the size limit"));
                    }
                    return String::from_utf8(rules)
                        .map_err(|_| network("robots.txt must be UTF-8"));
                }
                status => {
                    return Err(network(format!(
                        "robots.txt returned HTTP {}",
                        status.as_u16()
                    )));
                }
            }
        }
        Err(network("robots.txt exceeded the redirect limit"))
    }
}

fn redirect_target(url: &Url, headers: &header::HeaderMap, hop: usize) -> Result<Url, ModelError> {
    if hop >= MAX_REDIRECTS {
        return Err(network("HTTPS redirect limit exceeded"));
    }
    let location = headers
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| network("HTTPS redirect did not include a valid location"))?;
    let mut target = url
        .join(location)
        .map_err(|_| network("invalid HTTPS redirect destination"))?;
    target.set_fragment(None);
    validate_destination(&target)?;
    Ok(target)
}

fn permits(rules: &str, url: &Url) -> Result<(), ModelError> {
    if DefaultMatcher::default().one_agent_allowed_by_robots(rules, AGENT, url.as_str()) {
        Ok(())
    } else {
        Err(network("robots.txt disallows this artifact"))
    }
}

struct Body {
    response: Response,
    deadline: Instant,
}

impl Read for Body {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if Instant::now() >= self.deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "download deadline expired",
            ));
        }
        self.response.read(buffer)
    }
}

fn validate_destination(url: &Url) -> Result<(), ModelError> {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err(network(
            "a public HTTPS URL without credentials is required",
        ));
    }
    let host = url
        .host_str()
        .ok_or_else(|| network("HTTPS URL has no host"))?;
    if host
        .trim_matches(['[', ']'])
        .parse::<IpAddr>()
        .is_ok_and(|ip| !public_address(ip))
    {
        return Err(network("HTTPS destination is not a public address"));
    }
    Ok(())
}

struct PublicResolver;

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let addresses: Vec<_> = tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            validate_resolved(&addresses)?;
            Ok(Box::new(addresses.into_iter()) as Addrs)
        })
    }
}

fn validate_resolved(addresses: &[SocketAddr]) -> io::Result<()> {
    if addresses.is_empty()
        || addresses
            .iter()
            .any(|address| !public_address(address.ip()))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "DNS did not resolve exclusively to public addresses",
        ));
    }
    Ok(())
}

fn public_address(ip: IpAddr) -> bool {
    // Exclude IANA special-use networks, including transition and mapped IPv6 addresses.
    match ip {
        IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        IpAddr::V6(ip) => {
            let segments = ip.segments();
            segments[0] & 0xe000 == 0x2000
                && !matches!(
                    segments,
                    [0x2001, 0..=0x01ff | 0x0db8, ..] | [0x2002, ..] | [0x3fff, 0..=0x0fff, ..]
                )
        }
    }
}

fn network(detail: impl Into<String>) -> ModelError {
    ModelError::Network(detail.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_policy_rejects_nonpublic_destinations_and_plain_http() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "100.64.1.2",
            "169.254.1.2",
            "198.18.1.2",
            "::1",
            "fc00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(!public_address(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "2606:4700::1111"] {
            assert!(public_address(ip.parse().unwrap()), "{ip}");
        }
        for target in [
            "http://example.org/model.onnx",
            "https://127.0.0.1/model.onnx",
            "https://[::1]/model.onnx",
            "https://user@example.org/model.onnx",
        ] {
            assert!(validate_destination(&Url::parse(target).unwrap()).is_err());
        }
        assert!(
            validate_destination(&Url::parse("https://example.org/model.onnx").unwrap()).is_ok()
        );
    }

    #[test]
    fn robots_rules_cover_artifacts_and_allow_more_specific_paths() {
        let rules = "User-agent: OpenLens\nDisallow: /models\nAllow: /models/public\n";
        assert!(
            permits(
                rules,
                &Url::parse("https://example.org/models/private").unwrap()
            )
            .is_err()
        );
        assert!(
            permits(
                rules,
                &Url::parse("https://example.org/models/public/model.onnx").unwrap()
            )
            .is_ok()
        );
    }

    #[test]
    fn redirect_and_dns_answers_obey_destination_policy() {
        let base = Url::parse("https://example.org/models/a").unwrap();
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::LOCATION,
            header::HeaderValue::from_static("../asset"),
        );
        assert_eq!(
            redirect_target(&base, &headers, 0).unwrap().path(),
            "/asset"
        );
        assert!(redirect_target(&base, &headers, MAX_REDIRECTS).is_err());
        headers.insert(
            header::LOCATION,
            header::HeaderValue::from_static("https://127.0.0.1/artifact"),
        );
        assert!(redirect_target(&base, &headers, 0).is_err());

        let public = "8.8.8.8:0".parse().unwrap();
        let private = "10.1.2.3:0".parse().unwrap();
        assert!(validate_resolved(&[public]).is_ok());
        assert!(validate_resolved(&[public, private]).is_err());
        assert!(validate_resolved(&[]).is_err());
    }

    #[test]
    fn streamed_integrity_failures_are_retryable_without_a_published_revision() {
        const GRAPH: &[u8] = include_bytes!("../../../../fixtures/onnx/flatten.onnx");
        let manifest: ModelManifest =
            serde_json::from_str(include_str!("../../../../fixtures/onnx/flatten.json")).unwrap();
        let root = tempfile::tempdir().unwrap();
        let registry = ModelRegistry::new(root.path());
        let install = |data: &[u8]| {
            registry.install_with(manifest.clone(), |manifest, path, file| {
                check_stream(
                    manifest,
                    data,
                    |_| network("test stream failed"),
                    Some((path, file)),
                )
            })
        };

        for bad in [&GRAPH[..GRAPH.len() - 1], &[0; 118][..], &[0; 119][..]] {
            assert!(matches!(install(bad), Err(ModelError::Integrity(_))));
            assert!(registry.list().unwrap().is_empty());
        }
        assert_eq!(install(GRAPH).unwrap(), manifest);
        assert_eq!(
            registry.verify(&manifest.id, &manifest.revision).unwrap(),
            manifest
        );
    }
}
