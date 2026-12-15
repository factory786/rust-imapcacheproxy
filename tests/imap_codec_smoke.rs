//! Milestone 1 selection verification for `imap-codec`.
//!
//! These tests confirm that the selected crate (and its `imap-types` re-export)
//! compiles on the project toolchain and handles the protocol behaviours that
//! matter most for this project: command parsing, response encoding, and
//! binary-safe literal data.

use imap_codec::{
    decode::Decoder, encode::Encoder, imap_types::command::CommandBody, CommandCodec, ResponseCodec,
};

#[test]
fn decodes_and_round_trips_a_command() {
    let codec = CommandCodec::default();
    let (remaining, command) = codec.decode(b"A1 CAPABILITY\r\n").unwrap();

    assert!(remaining.is_empty());
    assert!(matches!(command.body, CommandBody::Capability));

    let encoded = codec.encode(&command).dump();
    let (remaining, decoded_again) = codec.decode(&encoded).unwrap();

    assert!(remaining.is_empty());
    assert_eq!(command, decoded_again);
}

#[test]
fn decodes_uid_fetch_with_uid_and_flag_items() {
    let codec = CommandCodec::default();
    let (remaining, command) = codec
        .decode(b"A2 UID FETCH 1:* (UID FLAGS INTERNALDATE RFC822.SIZE)\r\n")
        .unwrap();

    assert!(remaining.is_empty());
    match command.body {
        CommandBody::Fetch {
            sequence_set,
            uid: true,
            ..
        } => {
            // `1:*` is one range element, not two singles.
            assert_eq!(sequence_set.0.as_ref().len(), 1);
        }
        other => panic!("expected UID FETCH, got {other:?}"),
    }
}

#[test]
fn response_decoding_is_binary_safe_for_literals() {
    let codec = ResponseCodec::default();
    let input = b"* 1 FETCH (BODY[] {5}\r\nhello)\r\n";
    let (remaining, response) = codec.decode(input).unwrap();

    assert!(remaining.is_empty());

    let encoded = codec.encode(&response).dump();
    assert!(
        encoded.windows(5).any(|window| window == b"hello"),
        "literal payload must survive a decode/encode round trip: {encoded:?}"
    );
}

#[test]
fn incomplete_input_is_reported_instead_of_truncated() {
    let codec = CommandCodec::default();
    let result = codec.decode(b"A3 UID FETCH 1:* (UID FLAGS)");
    assert!(result.is_err(), "an unterminated command must not parse");
}
