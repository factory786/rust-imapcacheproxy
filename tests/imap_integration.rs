mod support;

use support::{Fixture, TestClient};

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
