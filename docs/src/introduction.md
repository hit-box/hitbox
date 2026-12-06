# Introduction

Hitbox is an asynchronous caching framework for Rust. You tell Hitbox what to cache.
Hitbox makes the cache key, keeps the response in a backend, and gives the stored
response to the next request for the same data.

You can use Hitbox in two ways:

- **As a middleware.** A [tower] layer caches the responses of an HTTP server or of an
  HTTP client. Your handlers do not change.
- **As function memoization.** The `#[cached]` attribute caches the result of an async
  function.

## What is in this book

This book is new. At this time it describes one part of Hitbox:

- **Configuration files.** The `hitbox-configuration` crate reads the rules of the cache
  from a YAML file. Start with the [quick start](configuration/quick-start.md).

For the other parts of Hitbox, use these sources:

- The [README] of the repository describes all the features.
- The API documentation on docs.rs describes each crate, for example [`hitbox`],
  [`hitbox-http`] and [`hitbox-tower`].
- The [examples] directory of the repository has complete programs.

## The version that this book describes

The book describes the `main` branch of the [repository]. The `main` branch can have
changes that are not in a released crate.

[tower]: https://docs.rs/tower
[README]: https://github.com/hit-box/hitbox#readme
[`hitbox`]: https://docs.rs/hitbox
[`hitbox-http`]: https://docs.rs/hitbox-http
[`hitbox-tower`]: https://docs.rs/hitbox-tower
[examples]: https://github.com/hit-box/hitbox/tree/main/examples
[repository]: https://github.com/hit-box/hitbox
