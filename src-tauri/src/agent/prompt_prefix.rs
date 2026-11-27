// Stable request-prefix hash (B1.5): sha256 over the system prompt and the
// tool schemas. The dialogue can grow all it wants — as long as the hash stays
// the same, the cacheable prefix is unchanged. A stray `now()` or a reordered
// tool list immediately shows up as a new hash, which is how a cache miss is
// told apart from a genuinely changed prompt.
use crate::llm::ToolSpec;
use sha2::{Digest, Sha256};

// Hash of the cacheable prefix: system prompt plus every tool schema, in
// name-sorted order (the catalog already hands them out sorted, but the hash
// must not depend on the caller's order). serde_json maps are BTreeMap-backed,
// so `to_string` is key-sorted too — the same spec always hashes identically.
pub fn hash(system: &str, tools: &[ToolSpec]) -> String {
    let mut specs: Vec<&ToolSpec> = tools.iter().collect();
    specs.sort_by(|a, b| a.name.cmp(&b.name));

    let mut hasher = Sha256::new();
    hasher.update(b"system\0");
    hasher.update(system.as_bytes());
    for spec in specs {
        hasher.update(b"\0tool\0");
        hasher.update(spec.name.as_bytes());
        hasher.update(b"\0description\0");
        hasher.update(spec.description.as_bytes());
        hasher.update(b"\0parameters\0");
        hasher.update(spec.parameters.to_string().as_bytes());
    }
    hex(&hasher.finalize())
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec(name: &str, description: &str) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            description: description.into(),
            parameters: json!({ "type": "object", "properties": {} }),
        }
    }

    #[test]
    fn identical_inputs_hash_identically() {
        let tools = [spec("a", "alpha"), spec("b", "beta")];
        assert_eq!(hash("sys", &tools), hash("sys", &tools));
        assert_eq!(hash("sys", &tools).len(), 64);
    }

    #[test]
    fn tool_order_does_not_change_the_hash() {
        let forward = [spec("a", "alpha"), spec("b", "beta")];
        let backward = [spec("b", "beta"), spec("a", "alpha")];
        assert_eq!(hash("sys", &forward), hash("sys", &backward));
    }

    #[test]
    fn any_stable_part_change_changes_the_hash() {
        let tools = [spec("a", "alpha")];
        let base = hash("sys", &tools);
        assert_ne!(base, hash("sys2", &tools));
        assert_ne!(base, hash("sys", &[spec("a", "changed")]));
        assert_ne!(base, hash("sys", &[spec("b", "alpha")]));
        let mut other = spec("a", "alpha");
        other.parameters = json!({ "type": "object", "required": ["x"] });
        assert_ne!(base, hash("sys", &[other]));
    }
}
