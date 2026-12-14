# Quick start

With the `hitbox-configuration` crate, the rules of the cache are in a YAML file. The file
says which requests to cache, what the cache key is, how long an entry lives, and where
the cache keeps the entries. To change a rule, you change the file. A new build of the
program is not necessary.

In this chapter you make a small [axum] server and cache one of its routes.

## Make the project

```sh
cargo new hitbox-quick-start
cd hitbox-quick-start
cargo add axum
cargo add hitbox-configuration --features moka
cargo add hitbox-tower
cargo add serde --features derive
cargo add tokio --features full
```

The `moka` feature of `hitbox-configuration` turns on the backend that this chapter uses.

> [!NOTE]
> `hitbox-configuration` is not on crates.io yet. Until its first release, get the two
> Hitbox crates from the repository: add `--git https://github.com/hit-box/hitbox` to
> their `cargo add` commands.

## Write the configuration file

Make the file `hitbox.yaml` in the directory of the project:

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

The file has two parts.

`backend` says where the cache keeps the entries. Here it is [Moka], a cache in the memory
of the process, with room for 10,000 entries. `key` and `value` set the formats of the
stored keys and values.

`endpoints` is a list of cache rules. This file has one rule, `user-by-id`:

- `request` selects the requests that the rule is for: `GET` requests to
  `/api/users/{id}`.
- `response` selects the responses that go into the cache: those with a 2xx status.
- `extractors` name the parts of a request that make the cache key: the method, and the
  `id` from the path. Thus each user has a separate entry.
- `policy` sets how long an entry lives: five minutes.

## Load the file

Put this program in `src/main.rs`:

```rust,no_run
use axum::{Router, body::Body, extract::Path, routing::get};
use hitbox_configuration::{Backend, ConfigEndpoints, Endpoint, parse_config};
use hitbox_tower::{Cache, SelectiveConfig};
use serde::Deserialize;

/// The layout of `hitbox.yaml`
#[derive(Deserialize)]
struct Config {
    backend: Backend,
    endpoints: ConfigEndpoints,
}

async fn user(Path(id): Path<u32>) -> String {
    println!("the handler runs for user {id}");
    format!("user {id}\n")
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let yaml = std::fs::read_to_string("hitbox.yaml")?;
    let config: Config = parse_config(&yaml)?;

    let backend = config.backend.into_backend()?;
    let endpoints: Vec<Endpoint<Body, Body>> = config.endpoints.into_endpoints()?;

    let cache = Cache::builder()
        .backend(backend)
        .config(SelectiveConfig::new(endpoints))
        .build();

    let app = Router::new()
        .route("/api/users/{id}", get(user))
        .layer(cache);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000").await?;
    axum::serve(listener, app).await?;
    Ok(())
}
```

The crate has a type for each part of the file: `Backend` and `ConfigEndpoints`. The
layout of the file is yours. In this program, the struct `Config` gives the two parts the
names `backend` and `endpoints`.

The program does these steps:

1. `parse_config` reads the YAML text into `Config`.
2. `into_backend` makes the backend, and `into_endpoints` makes the cache rules.
3. `Cache` is the [tower] layer of `hitbox-tower`. `SelectiveConfig` gives the list of
   rules to the layer. For each request, the layer uses the first rule whose `request`
   part matches the request. A request that no rule matches goes to the handler, and its
   response does not go into the cache.
4. The router gets the layer, so each request to the route goes through the cache.

The three functions of steps 1 and 2 return a `ConfigError` when they cannot use the file.

## Run the server

```sh
cargo run
```

In a second terminal, send the same request two times:

```sh
curl -i http://127.0.0.1:3000/api/users/42
curl -i http://127.0.0.1:3000/api/users/42
```

The first response has the header `x-cache-status: MISS`. The handler ran, the server
printed a line, and Hitbox put the response into the cache.

The second response has the header `x-cache-status: HIT`. It came from the cache. The
handler did not run, and the server printed no new line.

Now send some other requests:

- `curl -i http://127.0.0.1:3000/api/users/7` gives `MISS`. Another `id` makes another
  cache key.
- `curl -i http://127.0.0.1:3000/api/users/abc` gives the status 400 and `MISS` each time.
  Only a response with a 2xx status goes into the cache.
- `curl -i "http://127.0.0.1:3000/api/users/42?lang=en"` gives `HIT`. The query is not a
  part of the cache key, so this request gets the entry of user 42.

The last request shows a rule to remember: the cache key has only the parts that
`extractors` name. If a part of the request changes the response, put that part in
`extractors`.

## Change a rule

The program reads `hitbox.yaml` when it starts. In the file, change `ttl: 5m` to
`ttl: 5s`. Stop the server and start it again with `cargo run`. Cargo does not build the
program again, because the source did not change.

Send the request, wait for more than five seconds, and send the request again. The two
responses have `MISS`: after five seconds the entry is too old, and the handler runs
again.

[axum]: https://docs.rs/axum
[Moka]: https://github.com/moka-rs/moka
[tower]: https://docs.rs/tower
