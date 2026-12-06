# hitbox-configuration

YAML/file-based configuration support for the Hitbox caching framework.

This crate provides types and utilities for defining cache configurations
in configuration files, enabling runtime changes without recompilation.

## Overview

- **Endpoint configuration** - Define caching rules per endpoint
- **Predicate parsing** - Configure request/response predicates from YAML
- **Extractor parsing** - Configure cache key extractors from YAML
- **Backend configuration** - Configure backends from configuration files

## Main Types

- [`Endpoint`] - Cache configuration for a single endpoint
- [`EndpointBuilder`] - Fluent builder for endpoint configuration
- [`ConfigEndpoint`] - Parsed configuration from YAML/files
- [`Backend`] - Backend configuration from files

## Usage

```rust
use std::time::Duration;
use bytes::Bytes;
use http_body_util::Empty;
use hitbox::policy::PolicyConfig;
use hitbox_configuration::Endpoint;
use hitbox_http::extractors::{MethodConfig, MethodExtractor};
use hitbox_http::predicates::{request, response};
use hitbox_http::request as req;

let config = Endpoint::<Empty<Bytes>, Empty<Bytes>>::builder()
    .request_predicate(request::predicate())
    .response_predicate(response::predicate())
    .extractor(req::extractor().method(MethodConfig::new()))
    .policy(PolicyConfig::builder().ttl(Duration::from_secs(60)).build())
    .build();
```

## YAML Configuration Example

A configuration file can hold a backend and a list of endpoints:

```yaml
backend:
  type: Moka
  max_capacity: 10000
  key:
    format: Bitcode
  value:
    format: MessagePack

endpoints:
  - name: user-by-id
    request:
      - Method: GET
      - Path: "/api/users/{id}"
    response:
      - Status: Success
    extractors:
      - Method:
      - Path: "/api/users/{id}"
    policy:
      Enabled:
        ttl: 5m
```

This endpoint caches the response to `GET /api/users/{id}` when its status is 2xx.
The cache key holds the method and the `id`. An entry lives for five minutes.

The crate has a type for each part of the file: [`Backend`] and [`ConfigEndpoints`].
The layout of the file is yours:

```rust,no_run
use bytes::Bytes;
use hitbox_configuration::{Backend, ConfigEndpoints, Endpoint, parse_config};
use http_body_util::Full;
use serde::Deserialize;

#[derive(Deserialize)]
struct Config {
    backend: Backend,
    endpoints: ConfigEndpoints,
}

type Body = Full<Bytes>;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let yaml = std::fs::read_to_string("hitbox.yaml")?;
    let config: Config = parse_config(&yaml)?;

    // `into_backend` needs the feature of the backend: `moka` for this file
    let backend = config.backend.into_backend()?;
    let endpoints: Vec<Endpoint<Body, Body>> = config.endpoints.into_endpoints()?;

    Ok(())
}
```

Give the backend and the endpoints to the `Cache` layer of `hitbox-tower`:
`Cache::builder().backend(backend).config(SelectiveConfig::new(endpoints)).build()`.
