//! Parse locally submitted messages into stored metadata.

use mailparse::{MailHeaderMap, ParsedMail};

use crate::mailbox::{Envelope, MimePart, MimeStructure};

pub(crate) struct ParsedMessageMetadata {
    pub envelope: Option<Envelope>,
    pub headers: Option<String>,
    pub mime: Option<MimeStructure>,
}

pub(crate) fn parse_message_metadata(content: &[u8]) -> ParsedMessageMetadata {
    let Ok(parsed) = mailparse::parse_mail(content) else {
        return ParsedMessageMetadata {
            envelope: None,
            headers: None,
            mime: None,
        };
    };
    ParsedMessageMetadata {
        envelope: Some(envelope_from(&parsed)),
        headers: raw_headers(content).map(|headers| String::from_utf8_lossy(headers).into_owned()),
        mime: build_mime_part(&parsed, "").and_then(|root| MimeStructure::new(root).ok()),
    }
}

fn envelope_from(parsed: &ParsedMail<'_>) -> Envelope {
    let headers = &parsed.headers;
    Envelope {
        date: headers.get_first_value("Date"),
        subject: headers.get_first_value("Subject"),
        from: headers.get_all_values("From"),
        sender: headers.get_all_values("Sender"),
        reply_to: headers.get_all_values("Reply-To"),
        to: headers.get_all_values("To"),
        cc: headers.get_all_values("Cc"),
        bcc: headers.get_all_values("Bcc"),
        in_reply_to: headers.get_first_value("In-Reply-To"),
        message_id: headers.get_first_value("Message-ID"),
    }
}

fn build_mime_part(parsed: &ParsedMail<'_>, section: &str) -> Option<MimePart> {
    let (media_type, media_subtype) = parsed.ctype.mimetype.split_once('/')?;
    if media_type.is_empty() || media_subtype.is_empty() {
        return None;
    }
    let children = parsed
        .subparts
        .iter()
        .enumerate()
        .map(|(index, child)| {
            let child_section = if section.is_empty() {
                (index + 1).to_string()
            } else {
                format!("{section}.{}", index + 1)
            };
            build_mime_part(child, &child_section)
        })
        .collect::<Option<Vec<_>>>()?;
    Some(MimePart {
        section: section.to_string(),
        media_type: media_type.to_string(),
        media_subtype: media_subtype.to_string(),
        encoding: parsed.headers.get_first_value("Content-Transfer-Encoding"),
        size: Some(raw_body(parsed.raw_bytes).len() as u64),
        children,
    })
}

fn raw_headers(content: &[u8]) -> Option<&[u8]> {
    split_raw_headers_body(content).map(|(headers, _)| headers)
}

fn raw_body(content: &[u8]) -> &[u8] {
    split_raw_headers_body(content)
        .map(|(_, body)| body)
        .unwrap_or(content)
}

fn split_raw_headers_body(raw: &[u8]) -> Option<(&[u8], &[u8])> {
    if let Some(index) = find_bytes(raw, b"\r\n\r\n") {
        Some((&raw[..index], &raw[index + 4..]))
    } else {
        find_bytes(raw, b"\n\n").map(|index| (&raw[..index], &raw[index + 2..]))
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_envelope_headers_and_mime_structure() {
        let content = b"From: Alice <alice@example.com>\r\nTo: Bob <bob@example.com>\r\nSubject: hello\r\nMessage-ID: <m@example.com>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nbody\r\n--x--\r\n";
        let metadata = parse_message_metadata(content);
        let envelope = metadata.envelope.unwrap();
        assert_eq!(envelope.subject.as_deref(), Some("hello"));
        assert_eq!(envelope.from, vec!["Alice <alice@example.com>"]);
        assert_eq!(envelope.message_id.as_deref(), Some("<m@example.com>"));
        assert!(metadata.headers.unwrap().contains("Subject: hello"));
        let mime = metadata.mime.unwrap();
        assert_eq!(mime.root().media_type, "multipart");
        assert_eq!(mime.root().children.len(), 1);
        assert_eq!(mime.root().children[0].section, "1");
    }

    #[test]
    fn malformed_message_still_yields_headers_when_possible() {
        let metadata = parse_message_metadata(b"Subject: no body\r\n\r\n");
        assert_eq!(
            metadata.envelope.unwrap().subject.as_deref(),
            Some("no body")
        );
        assert!(metadata.headers.unwrap().contains("Subject: no body"));
    }
}
