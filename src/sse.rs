//! Incremental Server-Sent Events parsing (upstream) and formatting (to clients).

/// Collects `data:` lines across arbitrary chunk boundaries and yields each event's payload.
/// Token Plan also sends `id:`, `event:` and `:HTTP_STATUS/200` comment lines, which are ignored.
#[derive(Default)]
pub struct SseParser {
    buf: Vec<u8>,
    data: Vec<String>,
}

impl SseParser {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line);
            self.line(line.trim_end_matches(['\n', '\r']), &mut events);
        }
        events
    }

    pub fn finish(&mut self) -> Vec<String> {
        let mut events = Vec::new();
        let rest = String::from_utf8_lossy(&std::mem::take(&mut self.buf)).into_owned();
        if !rest.is_empty() {
            self.line(rest.trim_end_matches('\r'), &mut events);
        }
        self.line("", &mut events);
        events
    }

    fn line(&mut self, line: &str, events: &mut Vec<String>) {
        if line.is_empty() {
            if !self.data.is_empty() {
                events.push(std::mem::take(&mut self.data).join("\n"));
            }
        } else if let Some(d) = line.strip_prefix("data:") {
            self.data.push(d.strip_prefix(' ').unwrap_or(d).to_owned());
        }
    }
}

/// One `data:` event for a client stream.
pub fn event(json: &serde_json::Value) -> bytes::Bytes {
    bytes::Bytes::from(format!("data: {json}\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_events_across_chunks_and_ignores_metadata_lines() {
        let mut p = SseParser::default();
        let mut out = p.push(b"id:1\nevent:result\n:HTTP_STATUS/200\ndata:{\"a\"");
        assert!(out.is_empty());
        out.extend(p.push(b":1}\n\nid:2\r\ndata:{\"b\":2}\r\n\r\ndata:{\"c\":3}"));
        out.extend(p.finish());
        assert_eq!(out, vec![r#"{"a":1}"#, r#"{"b":2}"#, r#"{"c":3}"#]);
    }
}
