use sha2::{Digest, Sha256};

/// Hashes the parts of a request, each prefixed with its length so that no two part lists collide. An
/// absent part hashes like an empty one.
pub fn request_hash<'a>(parts: impl IntoIterator<Item = Option<&'a str>>) -> String {
    let mut digest = Sha256::new();
    for part in parts {
        let part = part.unwrap_or_default();
        digest.update(part.len().to_string());
        digest.update([0]);
        digest.update(part);
        digest.update([0]);
    }
    hex::encode(digest.finalize())
}

/// One part for a list. Reordering or repeating entries is the same request, so it hashes the same.
pub fn list_part<S: AsRef<str>>(values: &[S]) -> String {
    let mut values: Vec<&str> = values.iter().map(AsRef::as_ref).collect();
    values.sort_unstable();
    values.dedup();
    values.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_ignores_list_order_but_not_part_boundaries() {
        assert_eq!(list_part(&["b", "a", "b"]), list_part(&["a", "b"]));
        assert_ne!(request_hash([Some("ab"), Some("c")]), request_hash([Some("a"), Some("bc")]));
        assert_eq!(request_hash([None]), request_hash([Some("")]));
    }
}
