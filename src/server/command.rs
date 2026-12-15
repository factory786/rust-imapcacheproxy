use std::collections::BTreeSet;

/// A parsed IMAP command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCommand {
    pub tag: String,
    pub name: String,
    pub args: Vec<String>,
    pub raw_args: String,
}

/// Parse the tag, command name, and tokenized arguments.
pub fn parse(line: &str) -> Result<ParsedCommand, String> {
    let line = line.trim_end_matches(['\r', '\n']);
    if line.is_empty() {
        return Err("empty command".to_string());
    }
    let (tag, rest) = split_first(line).ok_or_else(|| "missing command".to_string())?;
    let (name, raw_args) = match split_first(rest) {
        Some((name, raw_args)) => (name, raw_args),
        None => (rest, ""),
    };
    if tag.is_empty() || name.is_empty() {
        return Err("missing tag or command".to_string());
    }
    if tag.chars().any(char::is_control) || name.chars().any(char::is_control) {
        return Err("control character in command".to_string());
    }
    Ok(ParsedCommand {
        tag: tag.to_string(),
        name: name.to_ascii_uppercase(),
        args: tokenize(raw_args)?,
        raw_args: raw_args.to_string(),
    })
}

/// Split the first whitespace-delimited token from the remainder.
pub fn split_first(input: &str) -> Option<(&str, &str)> {
    let input = input.trim_start();
    if input.is_empty() {
        return None;
    }
    match input.find(char::is_whitespace) {
        Some(index) => Some((&input[..index], input[index..].trim_start())),
        None => Some((input, "")),
    }
}

/// Tokenize an IMAP argument list, preserving quoted strings and parentheses.
pub fn tokenize(input: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut chars = input.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            ' ' | '\t' | '\r' | '\n' => {}
            '(' | ')' => tokens.push(character.to_string()),
            '"' => {
                let mut value = String::new();
                let mut closed = false;
                while let Some(next) = chars.next() {
                    match next {
                        '\\' => {
                            let escaped = chars
                                .next()
                                .ok_or_else(|| "unterminated escape".to_string())?;
                            value.push(escaped);
                        }
                        '"' => {
                            closed = true;
                            break;
                        }
                        other => value.push(other),
                    }
                }
                if !closed {
                    return Err("unterminated quoted string".to_string());
                }
                tokens.push(value);
            }
            '{' => return Err("literal arguments are not supported".to_string()),
            other => {
                let mut value = String::new();
                value.push(other);
                while let Some(next) = chars.peek() {
                    if next.is_whitespace() || *next == '(' || *next == ')' {
                        break;
                    }
                    value.push(chars.next().unwrap());
                }
                tokens.push(value);
            }
        }
    }
    Ok(tokens)
}

/// Parse a sequence set. `max` is the highest sequence number or UID.
pub fn parse_sequence_set(input: &str, max: u32) -> Result<BTreeSet<u32>, String> {
    let mut result = BTreeSet::new();
    if max == 0 {
        return Ok(result);
    }
    for part in input.split(',') {
        if part.is_empty() {
            return Err("empty sequence set element".to_string());
        }
        let (start, end) = match part.split_once(':') {
            Some((start, end)) => (
                parse_sequence_bound(start, max)?,
                parse_sequence_bound(end, max)?,
            ),
            None => {
                let value = parse_sequence_bound(part, max)?;
                (value, value)
            }
        };
        if start == 0 || end == 0 {
            return Err("sequence numbers must be non-zero".to_string());
        }
        let (start, end) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        if end - start > 100_000 {
            return Err("sequence range is too large".to_string());
        }
        result.extend(start..=end);
    }
    Ok(result)
}

fn parse_sequence_bound(value: &str, max: u32) -> Result<u32, String> {
    if value == "*" {
        return Ok(max);
    }
    value
        .parse::<u32>()
        .map_err(|_| format!("invalid sequence number: {value}"))
}

/// Parse a FETCH item list, preserving bracketed section names.
pub fn parse_fetch_items(input: &str) -> Vec<String> {
    let input = input.trim();
    let input = input
        .strip_prefix('(')
        .and_then(|value| value.strip_suffix(')'))
        .unwrap_or(input);
    let mut items = Vec::new();
    let mut current = String::new();
    let mut bracket_depth = 0u32;
    let mut paren_depth = 0u32;
    let mut quoted = false;
    let mut escaped = false;
    for character in input.chars() {
        if quoted {
            current.push(character);
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                quoted = false;
            }
            continue;
        }
        match character {
            '"' => {
                quoted = true;
                current.push(character);
            }
            '[' => {
                bracket_depth += 1;
                current.push(character);
            }
            ']' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                current.push(character);
            }
            '(' => {
                paren_depth += 1;
                current.push(character);
            }
            ')' => {
                paren_depth = paren_depth.saturating_sub(1);
                current.push(character);
            }
            character if character.is_whitespace() && bracket_depth == 0 && paren_depth == 0 => {
                if !current.is_empty() {
                    items.push(std::mem::take(&mut current));
                }
            }
            other => current.push(other),
        }
    }
    if !current.is_empty() {
        items.push(current);
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tag_command_and_quoted_arguments() {
        let command = parse("A1 LOGIN \"alice\" \"p a s s\"\r\n").unwrap();
        assert_eq!(command.tag, "A1");
        assert_eq!(command.name, "LOGIN");
        assert_eq!(command.args, vec!["alice", "p a s s"]);
    }

    #[test]
    fn rejects_unterminated_quotes_and_literals() {
        assert!(parse("A LOGIN \"alice").is_err());
        assert!(parse("A LOGIN {5}\r\n").is_err());
    }

    #[test]
    fn sequence_sets_handle_star_ranges_and_commas() {
        assert_eq!(
            parse_sequence_set("1,3:4,*", 5).unwrap(),
            BTreeSet::from([1, 3, 4, 5])
        );
        assert_eq!(
            parse_sequence_set("5:1", 5).unwrap(),
            BTreeSet::from([1, 2, 3, 4, 5])
        );
        assert!(parse_sequence_set("0", 5).is_err());
        assert!(parse_sequence_set("1", 0).unwrap().is_empty());
    }

    #[test]
    fn fetch_items_preserve_bracketed_sections() {
        assert_eq!(
            parse_fetch_items("(UID FLAGS BODY.PEEK[HEADER.FIELDS (SUBJECT FROM)] BODY[]<0.10>)"),
            vec![
                "UID",
                "FLAGS",
                "BODY.PEEK[HEADER.FIELDS (SUBJECT FROM)]",
                "BODY[]<0.10>"
            ]
        );
    }
}
