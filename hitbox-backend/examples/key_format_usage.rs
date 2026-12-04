//! Cache Key Format Example
//!
//! Demonstrates different cache key serialization formats.
//!
//! Formats shown:
//!   - Bitcode: Compact binary format (default)
//!   - URL-encoded: Human-readable format (for inspecting keys in Redis)
//!
//! Features shown:
//!   - Creating cache keys from key-value pairs
//!   - Serializing keys to different formats
//!   - Roundtrip serialization/deserialization in both formats
//!
//! Run:
//!   cargo run -p hitbox-backend --example key_format_usage
//!
//! Expected output:
//!   Shows original key, serialized formats, and roundtrip verification.

use hitbox_backend::CacheKeyFormat;
use hitbox_core::CacheKey;

fn main() {
    // Create a cache key
    let key = CacheKey::from_slice(&[
        ("method", Some("GET")),
        ("path", Some("/api/users/123")),
        ("tenant", Some("acme-corp")),
    ]);

    println!("Original CacheKey: {:?}\n", key);

    // Demonstrate different serialization formats

    // 1. Bitcode format (default, compact)
    let bitcode_format = CacheKeyFormat::Bitcode;
    let bitcode_serialized = bitcode_format.serialize(&key).unwrap();
    println!("Bitcode format ({} bytes):", bitcode_serialized.len());
    println!("  (binary data, not human-readable)");

    // Can deserialize back
    let bitcode_deserialized = bitcode_format.deserialize(&bitcode_serialized).unwrap();
    assert_eq!(key, bitcode_deserialized);
    println!("  ✓ Roundtrip successful!");

    // 2. URL-encoded format (human-readable)
    let urlencoded_format = CacheKeyFormat::UrlEncoded;
    let urlencoded_serialized = urlencoded_format.serialize(&key).unwrap();
    println!(
        "\nURL-encoded format ({} bytes):\n  {}",
        urlencoded_serialized.len(),
        String::from_utf8_lossy(&urlencoded_serialized)
    );
    let urlencoded_deserialized = urlencoded_format
        .deserialize(&urlencoded_serialized)
        .unwrap();
    assert_eq!(key, urlencoded_deserialized);
    println!("  ✓ Roundtrip successful!");

    println!("\n=== Use Case Recommendations ===");
    println!("• Bitcode:     most compact, the default for every backend");
    println!("• URL-encoded: readable keys, e.g. to inspect them in Redis");
}
