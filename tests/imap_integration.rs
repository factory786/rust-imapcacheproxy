mod support;

use std::sync::Arc;

use base64::Engine;
use imapcacheproxy::mailbox::{Flags, MailboxAttributes, SpecialUse};
use imapcacheproxy::upstream::RemoteMailbox;
use support::{FakeContentSource, Fixture, TestClient};

#[tokio::test]
async fn local_server_serves_cached_mail_over_imap() {
    let fixture = Fixture::new().await;
    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;

    assert!(client.line().await.starts_with("* OK"));

    let login = client.command("A1", "A1 LOGIN alice secret").await;
    assert!(login.contains("A1 OK"), "login response: {login}");

    let list = client.command("A2", "A2 LIST \"\" \"*\"").await;
    assert!(list.contains("\"work/INBOX\""), "list response: {list}");

    let select = client.command("A3", "A3 SELECT \"work/INBOX\"").await;
    assert!(select.contains("* 1 EXISTS"), "select response: {select}");

    let fetch = client
        .command("A4", "A4 UID FETCH 1 (BODY.PEEK[HEADER])")
        .await;
    assert!(fetch.contains("BODY[HEADER] {"), "fetch response: {fetch}");
    assert!(fetch.contains("Subject: integration test"));
    assert!(fetch.contains("A4 OK"), "fetch response: {fetch}");
}

#[tokio::test]
async fn uid_fetch_open_range_lists_messages_with_large_uids() {
    let fixture = Fixture::new().await;
    let sent = fixture.add_mailbox("Sent Items").await;
    fixture
        .database
        .upsert_mailbox(
            fixture.account_id,
            &RemoteMailbox {
                remote_name: "Sent Items".to_string(),
                delimiter: Some("/".to_string()),
                attributes: MailboxAttributes {
                    special_use: Some(SpecialUse::Sent),
                    ..MailboxAttributes::default()
                },
                uidvalidity: Some(41),
                uidnext: Some(1_500_002),
                highest_modseq: None,
            },
        )
        .await
        .unwrap();
    let sent = fixture.database.find_mailbox(sent.id).await.unwrap();
    fixture
        .add_message(
            &sent,
            1_500_001,
            "sent message",
            b"Subject: sent message\r\nFrom: Alice <alice@example.com>\r\n\r\nSent body\r\n",
            Flags {
                seen: true,
                ..Flags::default()
            },
        )
        .await;

    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;
    let login = client.command("U1", "U1 LOGIN alice secret").await;
    assert!(login.contains("U1 OK"), "{login}");

    let select = client.command("U2", "U2 SELECT \"work/Sent Items\"").await;
    assert!(select.contains("* 1 EXISTS"), "{select}");
    assert!(select.contains("[UIDNEXT 1500002]"), "{select}");

    let uids = client.command("U3", "U3 UID FETCH 1:* (UID FLAGS)").await;
    assert!(uids.contains("UID 1500001"), "{uids}");
    assert!(uids.contains("FLAGS (\\Seen)"), "{uids}");
    assert!(uids.contains("U3 OK"), "{uids}");
}

#[tokio::test]
async fn claws_envelope_fetch_lists_a_non_inbox_mailbox() {
    let fixture = Fixture::new().await;
    let sent = fixture.add_mailbox("Sent Items").await;
    fixture
        .database
        .upsert_mailbox(
            fixture.account_id,
            &RemoteMailbox {
                remote_name: "Sent Items".to_string(),
                delimiter: Some("/".to_string()),
                attributes: MailboxAttributes {
                    special_use: Some(SpecialUse::Sent),
                    ..MailboxAttributes::default()
                },
                uidvalidity: Some(41),
                uidnext: Some(42),
                highest_modseq: None,
            },
        )
        .await
        .unwrap();
    let sent = fixture.database.find_mailbox(sent.id).await.unwrap();
    fixture
        .add_message(
            &sent,
            7,
            "sent message",
            b"Date: Mon, 15 Dec 2026 12:00:00 +0000\r\nFrom: Alice <alice@example.com>\r\nTo: Bob <bob@example.com>\r\nSubject: sent message\r\nMessage-ID: <sent@example.com>\r\nReferences: <parent@example.com>\r\nIn-Reply-To: <parent@example.com>\r\n\r\nSent body\r\n",
            Flags {
                seen: true,
                ..Flags::default()
            },
        )
        .await;

    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;
    let login = client.command("C1", "C1 LOGIN alice secret").await;
    assert!(login.contains("C1 OK"), "{login}");
    let select = client.command("C2", "C2 SELECT \"work/Sent Items\"").await;
    assert!(select.contains("* 1 EXISTS"), "{select}");

    let fetch = client
        .command(
            "C3",
            "C3 UID FETCH 1:* (UID FLAGS RFC822.SIZE BODY.PEEK[HEADER.FIELDS (Date From To Cc Subject Message-ID References In-Reply-To)])",
        )
        .await;
    assert!(fetch.contains("UID 7"), "{fetch}");
    assert!(fetch.contains("RFC822.SIZE"), "{fetch}");
    assert!(
        fetch.contains(
            "BODY[HEADER.FIELDS (Date From To Cc Subject Message-ID References In-Reply-To)] {"
        ),
        "{fetch}"
    );
    assert!(fetch.contains("Subject: sent message"), "{fetch}");
    assert!(
        fetch.contains("References: <parent@example.com>"),
        "{fetch}"
    );
    assert!(fetch.contains("C3 OK"), "{fetch}");
}

#[tokio::test]
async fn namespace_and_hierarchical_list_expose_account_tree() {
    let fixture = Fixture::new().await;
    fixture
        .database
        .upsert_mailbox(
            fixture.account_id,
            &RemoteMailbox {
                remote_name: "Archive/2026".to_string(),
                delimiter: Some("/".to_string()),
                attributes: MailboxAttributes::default(),
                uidvalidity: Some(9),
                uidnext: Some(1),
                highest_modseq: None,
            },
        )
        .await
        .unwrap();

    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;
    let login = client.command("N1", "N1 LOGIN alice secret").await;
    assert!(login.contains("N1 OK"), "{login}");

    let namespace = client.command("N2", "N2 NAMESPACE").await;
    assert!(namespace.contains("(\"work/\" \"/\")"), "{namespace}");
    assert!(namespace.contains("N2 OK"), "{namespace}");

    let roots = client.command("N3", "N3 LIST \"\" \"%\"").await;
    assert!(
        roots.contains("(\\Noselect \\HasChildren) \"/\" \"work\""),
        "{roots}"
    );

    let children = client.command("N4", "N4 LIST \"work/\" \"%\"").await;
    assert!(children.contains("\"work/INBOX\""), "{children}");
    let children_without_trailing_separator =
        client.command("N4a", "N4a LIST \"work\" \"%\"").await;
    assert!(
        children_without_trailing_separator.contains("\"work/INBOX\""),
        "{children_without_trailing_separator}"
    );
    let archive = children
        .lines()
        .find(|line| line.contains("\"work/Archive\""))
        .expect("archive parent in LIST");
    assert!(archive.contains("\\HasChildren"), "{children}");

    let all = client.command("N5", "N5 LIST \"\" \"*\"").await;
    assert!(all.contains("\"work/INBOX\""), "{all}");
    assert!(all.contains("\"work/Archive/2026\""), "{all}");

    let subscribed = client.command("N6", "N6 LSUB \"\" \"*\"").await;
    assert!(subscribed.contains("\"work/INBOX\""), "{subscribed}");
    assert!(subscribed.contains("\"work/Archive/2026\""), "{subscribed}");
    assert!(
        subscribed.lines().any(|line| line.starts_with("* LSUB")),
        "{subscribed}"
    );
    assert!(
        !subscribed.lines().any(|line| line.starts_with("* LIST")),
        "{subscribed}"
    );
}

#[tokio::test]
async fn upstream_hierarchy_delimiters_translate_to_local_slashes() {
    let fixture = Fixture::new().await;
    fixture
        .database
        .upsert_mailbox(
            fixture.account_id,
            &RemoteMailbox {
                remote_name: "INBOX.Sub".to_string(),
                delimiter: Some(".".to_string()),
                attributes: MailboxAttributes::default(),
                uidvalidity: Some(4),
                uidnext: Some(1),
                highest_modseq: None,
            },
        )
        .await
        .unwrap();
    fixture
        .database
        .upsert_mailbox(
            fixture.account_id,
            &RemoteMailbox {
                remote_name: "Flat/Name".to_string(),
                delimiter: None,
                attributes: MailboxAttributes::default(),
                uidvalidity: Some(5),
                uidnext: Some(1),
                highest_modseq: None,
            },
        )
        .await
        .unwrap();

    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;
    let login = client.command("H1", "H1 LOGIN alice secret").await;
    assert!(login.contains("H1 OK"), "{login}");

    let list = client.command("H2", "H2 LIST \"\" \"*\"").await;
    assert!(list.contains("\"work/INBOX/Sub\""), "{list}");
    assert!(list.contains("\"work/Flat%2FName\""), "{list}");
    assert!(!list.contains("work/INBOX.Sub"), "{list}");

    let parents = client.command("H2a", "H2a LIST \"\" \"work/%\"").await;
    let parent = parents
        .lines()
        .find(|line| line.contains("\"work/INBOX\""))
        .expect("parent mailbox in LIST");
    assert!(parent.contains("\\HasChildren"), "{parents}");
    let children = client
        .command("H2b", "H2b LIST \"\" \"work/INBOX/%\"")
        .await;
    assert!(children.contains("\"work/INBOX/Sub\""), "{children}");

    let select_dot = client.command("H3", "H3 SELECT \"work/INBOX/Sub\"").await;
    assert!(select_dot.contains("[UIDVALIDITY 4]"), "{select_dot}");
    let legacy = client.command("H3a", "H3a SELECT \"work/INBOX.Sub\"").await;
    assert!(legacy.contains("[UIDVALIDITY 4]"), "{legacy}");
    let select_flat = client.command("H4", "H4 SELECT \"work/Flat%2FName\"").await;
    assert!(select_flat.contains("[UIDVALIDITY 5]"), "{select_flat}");

    let rename = client
        .command("H5", "H5 RENAME \"work/INBOX/Sub\" \"work/INBOX/Renamed\"")
        .await;
    assert!(rename.contains("H5 OK"), "{rename}");
    let renamed = client.command("H6", "H6 LIST \"\" \"work/INBOX/*\"").await;
    assert!(renamed.contains("\"work/INBOX/Renamed\""), "{renamed}");
}

#[tokio::test]
async fn create_rejects_collision_with_translated_upstream_name() {
    let fixture = Fixture::new().await;
    fixture
        .database
        .upsert_mailbox(
            fixture.account_id,
            &RemoteMailbox {
                remote_name: "INBOX.Sub".to_string(),
                delimiter: Some(".".to_string()),
                attributes: MailboxAttributes::default(),
                uidvalidity: Some(4),
                uidnext: Some(1),
                highest_modseq: None,
            },
        )
        .await
        .unwrap();

    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;
    let login = client.command("C1", "C1 LOGIN alice secret").await;
    assert!(login.contains("C1 OK"), "{login}");

    let create = client.command("C2", "C2 CREATE \"work/INBOX/Sub\"").await;
    assert!(create.contains("C2 NO [CONFLICT]"), "{create}");
}

#[tokio::test]
async fn list_exposes_account_root_and_exchange_special_use() {
    let fixture = Fixture::new().await;
    fixture
        .database
        .upsert_mailbox(
            fixture.account_id,
            &RemoteMailbox {
                remote_name: "Gesendete Elemente".to_string(),
                delimiter: Some("/".to_string()),
                attributes: MailboxAttributes::default(),
                uidvalidity: Some(2),
                uidnext: Some(1),
                highest_modseq: None,
            },
        )
        .await
        .unwrap();
    fixture
        .database
        .upsert_mailbox(
            fixture.account_id,
            &RemoteMailbox {
                remote_name: "Éléments envoyés".to_string(),
                delimiter: Some("/".to_string()),
                attributes: MailboxAttributes {
                    special_use: Some(SpecialUse::Sent),
                    ..MailboxAttributes::default()
                },
                uidvalidity: Some(3),
                uidnext: Some(1),
                highest_modseq: None,
            },
        )
        .await
        .unwrap();

    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;
    let login = client.command("S1", "S1 LOGIN alice secret").await;
    assert!(login.contains("S1 OK"), "{login}");

    let roots = client.command("S2", "S2 LIST \"\" \"%\"").await;
    assert!(
        roots.contains("(\\Noselect \\HasChildren) \"/\" \"work\""),
        "{roots}"
    );

    let list = client.command("S3", "S3 LIST \"\" \"*\"").await;
    let sent_by_name = list
        .lines()
        .find(|line| line.contains("work/Gesendete Elemente"))
        .expect("German Exchange sent mailbox in LIST");
    assert!(sent_by_name.contains("\\Sent"), "{sent_by_name}");
    let sent_by_attribute = list
        .lines()
        .find(|line| line.contains("work/Éléments envoyés"))
        .expect("localized Exchange sent mailbox in LIST");
    assert!(sent_by_attribute.contains("\\Sent"), "{sent_by_attribute}");
}

#[tokio::test]
async fn protocol_flow_covers_status_search_fetch_and_flags() {
    let fixture = Fixture::new().await;
    fixture
        .add_message(
            &fixture.mailbox,
            2,
            "second message",
            b"Subject: second message\r\nFrom: Alice <alice@example.com>\r\n\r\nsecond body\r\n",
            Flags::default(),
        )
        .await;
    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;

    let login = client.command("B1", "B1 LOGIN alice secret").await;
    assert!(login.contains("B1 OK"), "login response: {login}");

    let status = client
        .command("B2", "B2 STATUS \"work/INBOX\" (MESSAGES UNSEEN)")
        .await;
    assert!(status.contains("MESSAGES 2"), "status response: {status}");
    assert!(status.contains("UNSEEN 2"), "status response: {status}");

    let select = client.command("B3", "B3 SELECT \"work/INBOX\"").await;
    assert!(select.contains("* 2 EXISTS"), "select response: {select}");

    let search = client.command("B4", "B4 SEARCH UNSEEN").await;
    assert!(search.contains("* SEARCH 1 2"), "search response: {search}");

    let uid_search = client.command("B5", "B5 UID SEARCH ALL").await;
    assert!(
        uid_search.contains("* SEARCH 1 2"),
        "uid search response: {uid_search}"
    );

    let metadata = client.command("B6", "B6 FETCH 1 (UID FLAGS)").await;
    assert!(metadata.contains("UID 1"), "fetch response: {metadata}");

    let headers = client
        .command("B7", "B7 UID FETCH 2 (BODY.PEEK[HEADER.FIELDS (SUBJECT)])")
        .await;
    assert!(
        headers.contains("BODY[HEADER.FIELDS (SUBJECT)] {"),
        "header response: {headers}"
    );
    assert!(headers.contains("Subject: second message"));

    let partial = client.command("B8", "B8 UID FETCH 1 (BODY[]<0.10>)").await;
    assert!(
        partial.contains("BODY[]<0> {10}"),
        "partial response: {partial}"
    );
    assert!(partial.contains("Subject: i"));

    let store = client.command("B9", "B9 UID STORE 1 +FLAGS (\\Seen)").await;
    assert!(store.contains("FLAGS (\\Seen)"), "store response: {store}");

    let unseen = client.command("B10", "B10 SEARCH UNSEEN").await;
    assert!(unseen.contains("* SEARCH 2"), "search response: {unseen}");
}

#[tokio::test]
async fn authentication_failure_and_missing_mailbox_are_reported() {
    let fixture = Fixture::new().await;
    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;

    let failure = client.command("C1", "C1 LOGIN \"alice\" \"wrong\"").await;
    assert!(
        failure.contains("C1 NO [AUTHENTICATIONFAILED]"),
        "failure response: {failure}"
    );

    let login = client.command("C2", "C2 LOGIN \"alice\" \"secret\"").await;
    assert!(login.contains("C2 OK"), "login response: {login}");

    let examine = client.command("C3", "C3 EXAMINE \"work/INBOX\"").await;
    assert!(
        examine.contains("[READ-ONLY]"),
        "examine response: {examine}"
    );

    let missing = client.command("C4", "C4 SELECT \"work/MISSING\"").await;
    assert!(
        missing.contains("C4 NO [NONEXISTENT]"),
        "missing response: {missing}"
    );
}

#[tokio::test]
async fn authenticate_plain_supports_continuation_and_initial_response() {
    let fixture = Fixture::new().await;
    let server = fixture.start_server().await;
    let encoded = base64::engine::general_purpose::STANDARD.encode("\0alice\0secret");

    let mut client = TestClient::connect(server.local_addr).await;
    let greeting = client.line().await;
    assert!(greeting.contains("AUTH=PLAIN"), "greeting: {greeting}");

    let response = client
        .command_with_literal("D1", "D1 AUTHENTICATE PLAIN", encoded.as_bytes())
        .await;
    assert!(response.contains("+ \r\n"), "continuation: {response}");
    assert!(
        response.contains("D1 OK AUTHENTICATE completed"),
        "auth response: {response}"
    );
    let list = client.command("D2", "D2 LIST \"\" \"*\"").await;
    assert!(list.contains("\"work/INBOX\""), "list response: {list}");

    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;
    let response = client
        .command("D3", &format!("D3 AUTHENTICATE plain {encoded}"))
        .await;
    assert!(
        response.contains("D3 OK AUTHENTICATE completed"),
        "initial-response auth: {response}"
    );

    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;
    let response = client
        .command_with_literal("D4", "D4 AUTHENTICATE PLAIN", encoded.as_bytes())
        .await;
    assert!(
        response.contains("D4 OK AUTHENTICATE completed"),
        "continuation auth: {response}"
    );
}

#[tokio::test]
async fn authenticate_plain_rejects_bad_credentials_and_malformed_responses() {
    let fixture = Fixture::new().await;
    let server = fixture.start_server().await;
    let encoded = base64::engine::general_purpose::STANDARD.encode("\0alice\0wrong");

    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;
    let response = client
        .command_with_literal("E1", "E1 AUTHENTICATE PLAIN", encoded.as_bytes())
        .await;
    assert!(
        response.contains("E1 NO [AUTHENTICATIONFAILED]"),
        "bad-password response: {response}"
    );

    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;
    let response = client
        .command_with_literal("E2", "E2 AUTHENTICATE PLAIN", b"not-base64!")
        .await;
    assert!(
        response.contains("E2 BAD invalid SASL PLAIN response"),
        "malformed response: {response}"
    );
}

#[tokio::test]
async fn malformed_append_returns_no_not_bad() {
    let fixture = Fixture::new().await;
    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;

    let login = client.command("D1", "D1 LOGIN alice secret").await;
    assert!(login.contains("D1 OK"), "login response: {login}");

    let response = client.command("D4", "D4 APPEND \"work/INBOX\"").await;
    assert!(
        response.contains("D4 NO [CANNOT]"),
        "APPEND response: {response}"
    );

    let subscribe = client.command("D6", "D6 SUBSCRIBE \"work/INBOX\"").await;
    assert!(
        subscribe.contains("D6 OK"),
        "subscribe response: {subscribe}"
    );
}

#[tokio::test]
async fn client_can_create_local_mailbox() {
    let fixture = Fixture::new().await;
    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;

    let login = client.command("E1", "E1 LOGIN alice secret").await;
    assert!(login.contains("E1 OK"), "login response: {login}");

    let create = client.command("E2", "E2 CREATE \"Queue\"").await;
    assert!(create.contains("E2 OK"), "create response: {create}");

    let list = client.command("E3", "E3 LIST \"\" \"*\"").await;
    assert!(list.contains("\"work/Queue\""), "list response: {list}");

    let select = client.command("E4", "E4 SELECT \"Queue\"").await;
    assert!(select.contains("* 0 EXISTS"), "select response: {select}");

    let prefixed = client.command("E5", "E5 SELECT \"work/Queue\"").await;
    assert!(
        prefixed.contains("* 0 EXISTS"),
        "select response: {prefixed}"
    );

    let nested = client.command("E6", "E6 CREATE \"INBOX/Trash\"").await;
    assert!(nested.contains("E6 OK"), "nested response: {nested}");

    let nested_select = client.command("E7", "E7 SELECT \"INBOX/Trash\"").await;
    assert!(
        nested_select.contains("* 0 EXISTS"),
        "nested select response: {nested_select}"
    );

    let repeated = client.command("E8", "E8 CREATE \"Queue\"").await;
    assert!(repeated.contains("E8 OK"), "repeat response: {repeated}");
}

#[tokio::test]
async fn fetch_serves_cached_headers_without_stored_content() {
    let fixture = Fixture::new().await;
    fixture
        .add_header_only_message(
            &fixture.mailbox,
            7,
            "header only",
            "Subject: header only\r\nFrom: Alice <alice@example.com>\r\n\r\n",
            imapcacheproxy::mailbox::Flags::default(),
        )
        .await;
    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;

    let login = client.command("G1", "G1 LOGIN alice secret").await;
    assert!(login.contains("G1 OK"), "login response: {login}");

    let select = client.command("G2", "G2 SELECT \"work/INBOX\"").await;
    assert!(select.contains("* 2 EXISTS"), "select response: {select}");

    let fields = client
        .command(
            "G3",
            "G3 UID FETCH 7 (UID BODY.PEEK[HEADER.FIELDS (SUBJECT FROM)])",
        )
        .await;
    assert!(!fields.contains("NIL"), "fields response: {fields}");
    assert!(fields.contains("Subject: header only"), "{fields}");
    assert!(
        fields.contains("From: Alice <alice@example.com>"),
        "{fields}"
    );

    let header = client
        .command("G4", "G4 UID FETCH 7 (BODY.PEEK[HEADER])")
        .await;
    assert!(!header.contains("NIL"), "header response: {header}");
    assert!(header.contains("Subject: header only"), "{header}");
}

#[tokio::test]
async fn fetch_synthesizes_headers_from_envelope_when_headers_are_missing() {
    let fixture = Fixture::new().await;
    fixture
        .add_envelope_only_message(
            &fixture.mailbox,
            8,
            "envelope only",
            imapcacheproxy::mailbox::Flags::default(),
        )
        .await;
    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;

    let login = client.command("H1", "H1 LOGIN alice secret").await;
    assert!(login.contains("H1 OK"), "login response: {login}");

    let select = client.command("H2", "H2 SELECT \"work/INBOX\"").await;
    assert!(select.contains("* 2 EXISTS"), "select response: {select}");

    let fields = client
        .command(
            "H3",
            "H3 UID FETCH 8 (BODY.PEEK[HEADER.FIELDS (SUBJECT FROM TO)])",
        )
        .await;
    assert!(!fields.contains("NIL"), "fields response: {fields}");
    assert!(fields.contains("Subject: envelope only"), "{fields}");
    assert!(
        fields.contains("From: Alice <alice@example.com>"),
        "{fields}"
    );
    assert!(fields.contains("To: Bob <bob@example.com>"), "{fields}");
}

#[tokio::test]
async fn fetch_downloads_missing_body_on_demand_and_reuses_cache() {
    let fixture = Fixture::new().await;
    let message = fixture
        .add_envelope_only_message(&fixture.mailbox, 9, "download me", Flags::default())
        .await;
    let source = Arc::new(FakeContentSource::new(
        b"Subject: download me\r\nFrom: Alice <alice@example.com>\r\n\r\nbody from upstream\r\n",
    ));
    let server = fixture.start_server_with_source(source.clone()).await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;

    let login = client.command("I1", "I1 LOGIN alice secret").await;
    assert!(login.contains("I1 OK"), "login response: {login}");

    let select = client.command("I2", "I2 SELECT \"work/INBOX\"").await;
    assert!(select.contains("* 2 EXISTS"), "select response: {select}");

    let first = client.command("I3", "I3 UID FETCH 9 (BODY.PEEK[])").await;
    assert!(!first.contains("NIL"), "first fetch response: {first}");
    assert!(first.contains("body from upstream"), "{first}");
    assert_eq!(source.calls(), 1);

    let stored = fixture
        .database
        .find_message_by_id(message.id)
        .await
        .unwrap();
    assert!(stored.content.is_complete());

    let second = client.command("I4", "I4 UID FETCH 9 (BODY.PEEK[])").await;
    assert!(second.contains("body from upstream"), "{second}");
    assert_eq!(source.calls(), 1);
}

#[tokio::test]
async fn append_stores_message_in_local_only_mailbox() {
    let fixture = Fixture::new().await;
    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;

    let login = client.command("J1", "J1 LOGIN alice secret").await;
    assert!(login.contains("J1 OK"), "login response: {login}");
    let create = client.command("J2", "J2 CREATE \"work/Sent\"").await;
    assert!(create.contains("J2 OK"), "create response: {create}");

    let content = b"From: Alice <alice@example.com>\r\nTo: Bob <bob@example.com>\r\nSubject: appended\r\nMessage-ID: <append@example.com>\r\n\r\nhello from append\r\n";
    let prefix = format!("J3 APPEND \"work/Sent\" (\\Seen) {{{}}}", content.len());
    let append = client.command_with_literal("J3", &prefix, content).await;
    assert!(
        append.contains("J3 OK [APPENDUID"),
        "append response: {append}"
    );

    let select = client.command("J4", "J4 SELECT \"work/Sent\"").await;
    assert!(select.contains("* 1 EXISTS"), "select response: {select}");

    let fetch = client
        .command("J5", "J5 UID FETCH 1 (UID FLAGS BODY.PEEK[] ENVELOPE)")
        .await;
    assert!(
        fetch.contains("Subject: appended"),
        "fetch response: {fetch}"
    );
    assert!(
        fetch.contains("hello from append"),
        "fetch response: {fetch}"
    );
    assert!(fetch.contains("\\Seen"), "flags response: {fetch}");
    assert!(fetch.contains("\"appended\""), "envelope response: {fetch}");
}

#[tokio::test]
async fn append_to_upstream_mailbox_queues_an_operation() {
    let fixture = Fixture::new().await;
    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;

    let login = client.command("K1", "K1 LOGIN alice secret").await;
    assert!(login.contains("K1 OK"), "login response: {login}");

    let content = b"From: Alice <alice@example.com>\r\nTo: Bob <bob@example.com>\r\nSubject: queued\r\nMessage-ID: <queued@example.com>\r\n\r\nbody\r\n";
    let prefix = format!("K2 APPEND \"work/INBOX\" {{{}}}", content.len());
    let append = client.command_with_literal("K2", &prefix, content).await;
    assert!(
        append.contains("K2 OK [APPENDUID"),
        "append response: {append}"
    );

    let operations = fixture
        .database
        .pending_mailbox_operations(fixture.account_id)
        .await
        .unwrap();
    assert_eq!(operations.len(), 1);
    assert_eq!(operations[0].operation_type, "append");

    let select = client.command("K3", "K3 SELECT \"work/INBOX\"").await;
    assert!(select.contains("* 2 EXISTS"), "select response: {select}");

    let noop = client.command("K4", "K4 NOOP").await;
    assert!(noop.contains("K4 OK"), "session response: {noop}");
}

#[tokio::test]
async fn oversized_append_is_rejected_without_desynchronizing() {
    let fixture = Fixture::new().await;
    let server = fixture
        .start_server_with_config(imapcacheproxy::server::ServerConfig {
            local_addr: "127.0.0.1:0".parse().unwrap(),
            max_fetch_bytes: 8,
            ..imapcacheproxy::server::ServerConfig::default()
        })
        .await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;

    let login = client.command("L1", "L1 LOGIN alice secret").await;
    assert!(login.contains("L1 OK"), "login response: {login}");
    let create = client.command("L2", "L2 CREATE \"work/Sent\"").await;
    assert!(create.contains("L2 OK"), "create response: {create}");

    let append = client
        .command_with_literal("L3", "L3 APPEND \"work/Sent\" {100}", b"")
        .await;
    assert!(
        append.contains("L3 NO [LIMIT]"),
        "append response: {append}"
    );
    let noop = client.command("L4", "L4 NOOP").await;
    assert!(noop.contains("L4 OK"), "session response: {noop}");
}

#[tokio::test]
async fn delete_and_rename_local_only_mailboxes_preserve_messages() {
    let fixture = Fixture::new().await;
    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;

    let login = client.command("M1", "M1 LOGIN alice secret").await;
    assert!(login.contains("M1 OK"), "login response: {login}");
    let create = client.command("M2", "M2 CREATE \"work/Sent\"").await;
    assert!(create.contains("M2 OK"), "create response: {create}");
    let content = b"Subject: saved\r\nFrom: Alice <alice@example.com>\r\n\r\nsaved body\r\n";
    let prefix = format!("M3 APPEND \"work/Sent\" {{{}}}", content.len());
    let append = client.command_with_literal("M3", &prefix, content).await;
    assert!(append.contains("M3 OK"), "append response: {append}");

    let rename = client
        .command("M4", "M4 RENAME \"work/Sent\" \"work/Archive\"")
        .await;
    assert!(rename.contains("M4 OK"), "rename response: {rename}");
    let list = client.command("M5", "M5 LIST \"\" \"*\"").await;
    assert!(list.contains("\"work/Archive\""), "list response: {list}");
    assert!(!list.contains("\"work/Sent\""), "list response: {list}");

    let select = client.command("M6", "M6 SELECT \"work/Archive\"").await;
    assert!(select.contains("* 1 EXISTS"), "select response: {select}");
    let fetch = client.command("M7", "M7 UID FETCH 1 (BODY.PEEK[])").await;
    assert!(fetch.contains("saved body"), "fetch response: {fetch}");

    let delete = client.command("M8", "M8 DELETE \"work/Archive\"").await;
    assert!(delete.contains("M8 OK"), "delete response: {delete}");
    let list = client.command("M9", "M9 LIST \"\" \"*\"").await;
    assert!(!list.contains("\"work/Archive\""), "list response: {list}");

    let rename_upstream = client
        .command("M10", "M10 RENAME \"work/INBOX\" \"work/Other\"")
        .await;
    assert!(
        rename_upstream.contains("M10 OK"),
        "upstream rename response: {rename_upstream}"
    );
    let list = client.command("M11", "M11 LIST \"\" \"*\"").await;
    assert!(list.contains("\"work/Other\""), "list response: {list}");
    assert!(!list.contains("\"work/INBOX\""), "list response: {list}");

    let delete_upstream = client.command("M12", "M12 DELETE \"work/Other\"").await;
    assert!(
        delete_upstream.contains("M12 OK"),
        "upstream delete response: {delete_upstream}"
    );
    let list = client.command("M13", "M13 LIST \"\" \"*\"").await;
    assert!(!list.contains("\"work/Other\""), "list response: {list}");

    let operations = fixture
        .database
        .pending_mailbox_operations(fixture.account_id)
        .await
        .unwrap();
    assert!(operations
        .iter()
        .any(|operation| operation.operation_type == "rename_mailbox"));
    assert!(operations
        .iter()
        .any(|operation| operation.operation_type == "delete_mailbox"));

    let missing = client.command("M14", "M14 SELECT \"work/Archive\"").await;
    assert!(
        missing.contains("M14 NO [NONEXISTENT]"),
        "select response: {missing}"
    );
}

#[tokio::test]
async fn renamed_local_mailbox_survives_restart() {
    let fixture = Fixture::new().await;
    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;

    let login = client.command("N1", "N1 LOGIN alice secret").await;
    assert!(login.contains("N1 OK"), "login response: {login}");
    let create = client.command("N2", "N2 CREATE \"work/Drafts\"").await;
    assert!(create.contains("N2 OK"), "create response: {create}");
    let content = b"Subject: draft\r\n\r\ndraft body\r\n";
    let prefix = format!("N3 APPEND \"work/Drafts\" {{{}}}", content.len());
    let append = client.command_with_literal("N3", &prefix, content).await;
    assert!(append.contains("N3 OK"), "append response: {append}");
    let rename = client
        .command("N4", "N4 RENAME \"work/Drafts\" \"work/Later\"")
        .await;
    assert!(rename.contains("N4 OK"), "rename response: {rename}");
    let logout = client.command("N5", "N5 LOGOUT").await;
    assert!(logout.contains("N5 OK"), "logout response: {logout}");
    server.shutdown().await.unwrap();

    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;
    let login = client.command("O1", "O1 LOGIN alice secret").await;
    assert!(login.contains("O1 OK"), "login response: {login}");
    let select = client.command("O2", "O2 SELECT \"work/Later\"").await;
    assert!(select.contains("* 1 EXISTS"), "select response: {select}");
    let fetch = client.command("O3", "O3 UID FETCH 1 (BODY.PEEK[])").await;
    assert!(fetch.contains("draft body"), "fetch response: {fetch}");
}

#[tokio::test]
async fn rename_rejects_existing_local_mailbox_name() {
    let fixture = Fixture::new().await;
    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;

    let login = client.command("P1", "P1 LOGIN alice secret").await;
    assert!(login.contains("P1 OK"), "login response: {login}");
    let first = client.command("P2", "P2 CREATE \"work/Sent\"").await;
    assert!(first.contains("P2 OK"), "create response: {first}");
    let second = client.command("P3", "P3 CREATE \"work/Temp\"").await;
    assert!(second.contains("P3 OK"), "create response: {second}");
    let rename = client
        .command("P4", "P4 RENAME \"work/Sent\" \"work/Temp\"")
        .await;
    assert!(
        rename.contains("P4 NO [CONFLICT]"),
        "rename response: {rename}"
    );
    let select = client.command("P5", "P5 SELECT \"work/Sent\"").await;
    assert!(select.contains("P5 OK"), "select response: {select}");
}

#[tokio::test]
async fn copy_and_move_to_local_only_mailbox_stay_local() {
    let fixture = Fixture::new().await;
    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;

    let login = client.command("Q1", "Q1 LOGIN alice secret").await;
    assert!(login.contains("Q1 OK"), "login response: {login}");
    let sent = client.command("Q2", "Q2 CREATE \"work/Sent\"").await;
    assert!(sent.contains("Q2 OK"), "create response: {sent}");
    let archive = client.command("Q3", "Q3 CREATE \"work/Archive\"").await;
    assert!(archive.contains("Q3 OK"), "create response: {archive}");

    let content = b"Subject: copied\r\n\r\ncopy body\r\n";
    let prefix = format!("Q4 APPEND \"work/Sent\" {{{}}}", content.len());
    let append = client.command_with_literal("Q4", &prefix, content).await;
    assert!(append.contains("Q4 OK"), "append response: {append}");

    let select = client.command("Q5", "Q5 SELECT \"work/Sent\"").await;
    assert!(select.contains("* 1 EXISTS"), "select response: {select}");
    let copy = client.command("Q6", "Q6 COPY 1 \"work/Archive\"").await;
    assert!(copy.contains("Q6 OK"), "copy response: {copy}");
    let select = client.command("Q7", "Q7 SELECT \"work/Archive\"").await;
    assert!(select.contains("* 1 EXISTS"), "select response: {select}");
    let fetch = client.command("Q8", "Q8 UID FETCH 1 (BODY.PEEK[])").await;
    assert!(fetch.contains("copy body"), "fetch response: {fetch}");

    let select = client.command("Q9", "Q9 SELECT \"work/Sent\"").await;
    assert!(select.contains("* 1 EXISTS"), "select response: {select}");
    let move_response = client.command("Q10", "Q10 MOVE 1 \"work/Archive\"").await;
    assert!(
        move_response.contains("Q10 OK"),
        "move response: {move_response}"
    );
    assert!(
        move_response.contains("* 1 EXPUNGE"),
        "move response: {move_response}"
    );
    let select = client.command("Q11", "Q11 SELECT \"work/Sent\"").await;
    assert!(select.contains("* 0 EXISTS"), "select response: {select}");
    let select = client.command("Q12", "Q12 SELECT \"work/Archive\"").await;
    assert!(select.contains("* 2 EXISTS"), "select response: {select}");

    let select = client.command("Q13", "Q13 SELECT \"work/Sent\"").await;
    assert!(select.contains("* 0 EXISTS"), "select response: {select}");
    let copy_upstream = client.command("Q14", "Q14 COPY 1 \"work/INBOX\"").await;
    assert!(
        copy_upstream.contains("Q14 NO [CANNOT]"),
        "copy response: {copy_upstream}"
    );

    let pending = fixture
        .database
        .pending_mailbox_operations(fixture.account_id)
        .await
        .unwrap();
    assert!(
        pending.is_empty(),
        "unexpected queued operations: {pending:?}"
    );
}

#[tokio::test]
async fn list_marks_recognized_special_use_mailboxes() {
    let fixture = Fixture::new().await;
    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;

    let capability = client.command("R1", "R1 CAPABILITY").await;
    assert!(
        capability.contains("SPECIAL-USE"),
        "capability response: {capability}"
    );
    let login = client.command("R2", "R2 LOGIN alice secret").await;
    assert!(login.contains("R2 OK"), "login response: {login}");
    for (tag, name) in [
        ("R3", "work/Sent"),
        ("R4", "work/Drafts"),
        ("R5", "work/Trash"),
        ("R6", "work/Junk"),
        ("R7", "work/Gesendet"),
        ("R8", "work/Papierkorb"),
        ("R9", "work/Archive"),
    ] {
        let response = client
            .command(tag, &format!("{tag} CREATE \"{name}\""))
            .await;
        assert!(
            response.contains(&format!("{tag} OK")),
            "create response: {response}"
        );
    }

    let list = client.command("R10", "R10 LIST \"\" \"*\"").await;
    for (name, attribute) in [
        ("work/Sent", "\\Sent"),
        ("work/Drafts", "\\Drafts"),
        ("work/Trash", "\\Trash"),
        ("work/Junk", "\\Junk"),
        ("work/Gesendet", "\\Sent"),
        ("work/Papierkorb", "\\Trash"),
    ] {
        let line = list
            .lines()
            .find(|line| line.contains(&format!("\"{name}\"")))
            .unwrap_or_else(|| panic!("missing {name} in {list}"));
        assert!(
            line.contains(attribute),
            "{name} should have {attribute}: {line}"
        );
    }
    let archive = list
        .lines()
        .find(|line| line.contains("\"work/Archive\""))
        .expect("Archive in LIST");
    assert!(!archive.contains("\\Sent"), "Archive attributes: {archive}");
    assert!(
        !archive.contains("\\Drafts"),
        "Archive attributes: {archive}"
    );
    assert!(
        !archive.contains("\\Trash"),
        "Archive attributes: {archive}"
    );
    assert!(!archive.contains("\\Junk"), "Archive attributes: {archive}");
}

#[tokio::test]
async fn command_literals_are_accepted_for_text_arguments() {
    let fixture = Fixture::new().await;
    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;

    let login = client
        .command_with_literals("T1", &["T1 LOGIN {5}", " {6}", ""], &[b"alice", b"secret"])
        .await;
    assert!(login.contains("T1 OK"), "literal login response: {login}");

    let create = client
        .command_with_literals("T2", &["T2 CREATE {11}", ""], &[b"work/My Box"])
        .await;
    assert!(
        create.contains("T2 OK"),
        "literal create response: {create}"
    );

    let select = client
        .command_with_literals("T3", &["T3 SELECT {11}", ""], &[b"work/My Box"])
        .await;
    assert!(
        select.contains("T3 OK"),
        "literal select response: {select}"
    );

    let non_sync = client
        .command_with_non_sync_literal("T4", "T4 SELECT {11+}", b"work/My Box")
        .await;
    assert!(
        non_sync.contains("T4 OK"),
        "non-synchronizing literal response: {non_sync}"
    );

    let noop = client.command("T5", "T5 NOOP").await;
    assert!(noop.contains("T5 OK"), "session after literals: {noop}");
}

#[tokio::test]
async fn invalid_and_oversized_command_literals_keep_the_session_usable() {
    let fixture = Fixture::new().await;
    let server = fixture.start_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;

    let invalid = client
        .command_with_literals("U1", &["U1 LOGIN alice {1}", ""], &[&[0xff]])
        .await;
    assert!(
        invalid.contains("U1 BAD [INVALID]"),
        "invalid literal response: {invalid}"
    );

    let oversized = client
        .command_with_literals("U2", &["U2 CREATE {100000000}", ""], &[b""])
        .await;
    assert!(
        oversized.contains("U2 NO [LIMIT]"),
        "oversized literal response: {oversized}"
    );

    let noop = client.command("U3", "U3 NOOP").await;
    assert!(noop.contains("U3 OK"), "session after errors: {noop}");
}

#[tokio::test]
async fn cached_only_accounts_are_hidden_by_default_and_read_only_when_enabled() {
    let fixture = Fixture::new().await;
    fixture.enable_cached_only_serving().await;

    let default_server = fixture.start_server().await;
    let mut default_client = TestClient::connect(default_server.local_addr).await;
    default_client.line().await;
    let denied = default_client
        .command("CO1", "CO1 LOGIN alice secret")
        .await;
    assert!(
        denied.contains("CO1 NO [AUTHENTICATIONFAILED]"),
        "default denial response: {denied}"
    );

    let server = fixture.start_cached_only_server().await;
    let mut client = TestClient::connect(server.local_addr).await;
    client.line().await;
    let login = client.command("CO2", "CO2 LOGIN alice secret").await;
    assert!(login.contains("CO2 OK"), "login response: {login}");

    let list = client.command("CO3", "CO3 LIST \"\" \"*\"").await;
    assert!(list.contains("\"work/INBOX\""), "list response: {list}");

    let select = client.command("CO4", "CO4 SELECT \"work/INBOX\"").await;
    assert!(select.contains("* 1 EXISTS"), "select response: {select}");

    let fetch = client
        .command("CO5", "CO5 UID FETCH 1 (BODY.PEEK[HEADER])")
        .await;
    assert!(
        fetch.contains("Subject: integration test"),
        "fetch: {fetch}"
    );

    let store = client
        .command("CO6", "CO6 UID STORE 1 +FLAGS (\\Seen)")
        .await;
    assert!(
        store.contains("NO [CANNOT]") && store.contains("cached-only"),
        "store response: {store}"
    );

    let create = client.command("CO7", "CO7 CREATE \"work/Local\"").await;
    assert!(
        create.contains("NO [CANNOT]") && create.contains("cached-only"),
        "create response: {create}"
    );

    let delete = client.command("CO8", "CO8 DELETE \"work/INBOX\"").await;
    assert!(
        delete.contains("NO [CANNOT]") && delete.contains("cached-only"),
        "delete response: {delete}"
    );
}
