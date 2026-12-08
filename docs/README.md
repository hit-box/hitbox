<!-- cspell:ignore mdbook -->

# The Hitbox book

This directory has the source of the book. The table of contents is
[`src/SUMMARY.md`](src/SUMMARY.md).

## Build the book

Install [mdBook] 0.5. Then, from the root of the repository:

```sh
mdbook serve docs --open
```

CI builds the book with `mdbook build docs`.

## The examples are tests

- A `yaml` code block is a complete configuration file: a `backend` and a list of
  `endpoints`. A test in `hitbox-test/tests/integration/book.rs` loads each block.
- A `rust` code block is a documentation test: `cargo test-book` compiles it. For this,
  `hitbox-test/src/book.rs` must include the page.
- Each code block names its language.

When a chapter says what an example does, add a test for that to
`hitbox-test/tests/integration/book.rs`.

[mdBook]: https://rust-lang.github.io/mdBook/
