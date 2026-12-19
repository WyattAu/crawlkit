//! Fast non-cryptographic map hashing for per-page analyzer scratch.
//!
//! These maps are built and dropped within one page's analysis; their keys
//! are page-derived short strings or small tuples. [`FastHashBuilder`] is the
//! estate's canonical non-cryptographic hasher (hash-kit's `hash-fast`),
//! already used by `uring-kit` and `actor-kit` for exactly this shape.
//!
//! Not a security boundary: a hostile page controls some keys, but the maps
//! are per-page and bounded by the page's own findings, so the worst case is
//! a slow page, never unbounded memory.

pub(crate) use hash_fast::FastHashBuilder;

/// `HashMap` with the fast hasher, for per-page scratch.
pub(crate) type FastMap<K, V> = std::collections::HashMap<K, V, FastHashBuilder>;

/// `HashSet` with the fast hasher, for per-page scratch.
pub(crate) type FastSet<K> = std::collections::HashSet<K, FastHashBuilder>;
