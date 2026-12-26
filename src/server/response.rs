use crate::mailbox::{Envelope, Flags, Message, MimePart};

/// Quote an IMAP string.
pub fn quote(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for character in value.chars() {
        match character {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\r' | '\n' => quoted.push(' '),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

pub fn nstring(value: Option<&str>) -> String {
    value.map(quote).unwrap_or_else(|| "NIL".to_string())
}

pub fn format_flags(flags: &Flags) -> String {
    let mut values = Vec::new();
    if flags.seen {
        values.push("\\Seen".to_string());
    }
    if flags.answered {
        values.push("\\Answered".to_string());
    }
    if flags.flagged {
        values.push("\\Flagged".to_string());
    }
    if flags.deleted {
        values.push("\\Deleted".to_string());
    }
    if flags.draft {
        values.push("\\Draft".to_string());
    }
    if flags.recent {
        values.push("\\Recent".to_string());
    }
    values.extend(flags.keywords.iter().cloned());
    format!("({})", values.join(" "))
}

pub fn format_envelope(envelope: Option<&Envelope>) -> String {
    let Some(envelope) = envelope else {
        return "NIL".to_string();
    };
    let sender = if envelope.sender.is_empty() {
        &envelope.from
    } else {
        &envelope.sender
    };
    let reply_to = if envelope.reply_to.is_empty() {
        &envelope.from
    } else {
        &envelope.reply_to
    };
    format!(
        "({} {} {} {} {} {} {} {} {} {})",
        nstring(envelope.date.as_deref()),
        nstring(envelope.subject.as_deref()),
        format_addresses(&envelope.from),
        format_addresses(sender),
        format_addresses(reply_to),
        format_addresses(&envelope.to),
        format_addresses(&envelope.cc),
        format_addresses(&envelope.bcc),
        nstring(envelope.in_reply_to.as_deref()),
        nstring(envelope.message_id.as_deref())
    )
}

fn format_addresses(addresses: &[String]) -> String {
    if addresses.is_empty() {
        return "NIL".to_string();
    }
    let values = addresses
        .iter()
        .map(|address| format_address(address))
        .collect::<Vec<_>>()
        .join(" ");
    format!("({values})")
}

fn format_address(value: &str) -> String {
    let (name, address) = match value.rsplit_once('<') {
        Some((name, rest)) => (
            Some(name.trim().trim_matches('"').to_string()),
            rest.trim_end_matches('>').trim().to_string(),
        ),
        None => (None, value.trim().to_string()),
    };
    let (mailbox, host) = match address.rsplit_once('@') {
        Some((mailbox, host)) => (mailbox.to_string(), Some(host.to_string())),
        None => (address, None),
    };
    format!(
        "({} NIL {} {})",
        nstring(name.as_deref().filter(|name| !name.is_empty())),
        quote(&mailbox),
        nstring(host.as_deref())
    )
}

pub fn format_bodystructure(message: &Message) -> String {
    match &message.mime {
        Some(mime) => format_mime_part(mime.root(), message.size),
        None => format!(
            "(\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" {} 0 NIL NIL NIL NIL)",
            message.size
        ),
    }
}

fn format_mime_part(part: &MimePart, fallback_size: u64) -> String {
    if part.children.is_empty() {
        let size = part.size.unwrap_or(fallback_size);
        return format!(
            "({} {} NIL NIL NIL {} {} 0 NIL NIL NIL NIL)",
            quote(&part.media_type.to_ascii_uppercase()),
            quote(&part.media_subtype.to_ascii_uppercase()),
            nstring(part.encoding.as_deref()),
            size
        );
    }
    let children = part
        .children
        .iter()
        .map(|child| format_mime_part(child, fallback_size))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "({} {})",
        children,
        quote(&part.media_subtype.to_ascii_uppercase())
    )
}

pub fn format_internal_date(timestamp: Option<i64>) -> String {
    let timestamp = timestamp.unwrap_or(0);
    let days = timestamp.div_euclid(86_400);
    let seconds = timestamp.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds / 3_600;
    let minute = (seconds % 3_600) / 60;
    let second = seconds % 60;
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    format!(
        "{day:02}-{}-{year:04} {hour:02}:{minute:02}:{second:02} +0000",
        MONTHS[(month - 1) as usize]
    )
}

pub fn parse_imap_date(value: &str) -> Option<i64> {
    let mut parts = value.split('-');
    let day = parts.next()?.parse::<i64>().ok()?;
    let month = match parts.next()?.to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let year = parts.next()?.parse::<i64>().ok()?;
    if !(1..=31).contains(&day) || year < 1970 {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86_400)
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_escape_backslashes_and_quotes() {
        assert_eq!(quote("a\"b\\c"), "\"a\\\"b\\\\c\"");
        assert_eq!(nstring(None), "NIL");
    }

    #[test]
    fn formats_internal_date_as_imap_datetime() {
        assert_eq!(format_internal_date(Some(0)), "01-Jan-1970 00:00:00 +0000");
        assert_eq!(
            format_internal_date(Some(1_797_336_000)),
            "15-Dec-2026 12:00:00 +0000"
        );
    }

    #[test]
    fn parses_imap_dates() {
        assert_eq!(parse_imap_date("15-Dec-2026"), Some(1_797_292_800));
        assert_eq!(parse_imap_date("bad"), None);
    }

    #[test]
    fn formats_simple_envelope_and_flags() {
        let envelope = Envelope {
            subject: Some("hello".to_string()),
            from: vec!["Test <user@example.com>".to_string()],
            ..Envelope::default()
        };
        let formatted = format_envelope(Some(&envelope));
        assert!(formatted.contains("\"hello\""));
        assert!(formatted.contains("\"user\" \"example.com\""));

        let mut flags = Flags {
            seen: true,
            ..Flags::default()
        };
        flags.keywords.insert("$Forwarded".to_string());
        assert_eq!(format_flags(&flags), "(\\Seen $Forwarded)");
    }
}
