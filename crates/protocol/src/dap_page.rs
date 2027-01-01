//! DAP offsets refer to direct children only. Some adapters ignore paging
//! and send the whole collection on every request, even after a paged reply.
use super::Value;
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Default, Clone, Debug)]
pub(super) struct Pages {
    pub(super) unpaged: bool,
    signatures: Vec<(usize, u64)>,
}

fn digest(raw: &[Value]) -> u64 {
    let mut hash = DefaultHasher::new();
    for item in raw {
        for field in ["name", "evaluateName", "value", "type"] {
            item[field].as_str().hash(&mut hash);
        }
        item["variablesReference"].as_i64().hash(&mut hash);
    }
    hash.finish()
}

pub(super) fn total(raw: &Value) -> Option<usize> {
    let count = |field: &str| raw[field].as_u64().unwrap_or_default();
    let n = count("namedVariables").saturating_add(count("indexedVariables"));
    usize::try_from(n).ok().filter(|n| *n != 0)
}

impl Pages {
    pub(super) fn reset(&mut self) {
        self.signatures.clear();
    }
    pub(super) fn reject(&mut self, message: &str) {
        self.unpaged |= message.to_ascii_lowercase().contains("paging");
    }

    /// Callers doing further fallible validation should stage this on a
    /// clone and commit the new cursor only after inserting the rows.
    pub(super) fn read<'a>(
        &mut self,
        items: &'a [Value],
        start: usize,
        count: usize,
        total: Option<usize>,
    ) -> Result<(&'a [Value], bool), &'static str> {
        if count == 0 {
            return Err("No space for another variable page");
        }
        let unpaged = self.unpaged || items.len() > count;
        let error = "Variable order changed. Collapse and reopen this branch.";
        let page = if unpaged {
            let mut offset = 0;
            for &(len, hash) in &self.signatures {
                let prefix = items.get(offset..offset + len).ok_or(error)?;
                if digest(prefix) != hash {
                    return Err(error);
                }
                offset += len;
            }
            if offset != start {
                return Err(error);
            }
            &items[start..]
        } else {
            items
        };
        let n = page.len().min(count);
        let page = &page[..n];
        if n == 0 && total.is_some_and(|size| start < size) {
            return Err("Adapter returned no variables before the end of the collection");
        }
        if page.iter().any(|row| !row["name"].is_string()) {
            return Err("Malformed variable page");
        }
        let signature = (n, digest(page));
        if n != 0 && !unpaged && self.signatures.contains(&signature) {
            return Err("Adapter repeated a variable page");
        }
        let loaded = start + n;
        let more = if unpaged {
            loaded < items.len()
        } else {
            total
                .filter(|&size| size >= loaded)
                .map_or(n == count, |size| loaded < size)
        };
        self.unpaged = unpaged;
        if n != 0 {
            self.signatures.push(signature);
        }
        Ok((page, more))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn mixed_responses_verify_prefix_before_continuing() {
        let raw = [
            json!({"name":"a"}),
            json!({"name":"b"}),
            json!({"name":"c"}),
        ];
        let mut p = Pages::default();
        assert!(p.read(&raw[..1], 0, 1, Some(3)).unwrap().1);
        assert!(p.read(&raw[1..], 1, 1, Some(3)).is_err());
        assert!(!p.unpaged);
        assert_eq!(p.read(&raw, 1, 1, Some(3)).unwrap(), (&raw[1..2], true));
        assert!(p.unpaged);
        assert_eq!(p.read(&raw, 2, 1, None).unwrap(), (&raw[2..], false));
        p.reset();
        assert_eq!(p.read(&raw, 0, 2, None).unwrap(), (&raw[..2], true));
    }
}
