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

```yaml
backend:
  type: Moka
  max_capacity: 10000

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
    ttl: 60
    stale: 300
```

`exist` for a header or a jq expression, and `exists` for a query parameter, take
a boolean. With `false` the value must be absent, for example to skip requests
that have a header:

```yaml
request:
  - Method: GET
  - Header:
      Authorization: { exist: false }
```

A `request` list replaces the default check for `GET`, so the list names the
method. For a jq expression, no output and `null` are absent, and `false` is a value.

Predicates are not part of the cache key. After a change of a predicate, an entry
stored before it can still be served. To leave such entries behind, give the
endpoint a new `version`.

Every list runs in the order it is written. Put cheap predicates, such as
`Method` and `Path`, before a `Body` predicate: a `Body` predicate that cannot
evaluate the body, such as `jq` on a body that is not JSON, sends the request
to the upstream without trying the next endpoints. Put a `Body` extractor last
for the same reason: it reads the body only of a request that the other
extractors accept. The order of `extractors` is also the order of the parts in
the cache key, so a reorder makes the stored entries of the endpoint miss.
