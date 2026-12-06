use std::time::Duration;
use tiny_redis::command::{execute, Command};
use tiny_redis::storage::new_store;

#[tokio::test]
async fn set_and_get() {
    let store = new_store();
    execute(Command::Set {
        key: "name".to_string(),
        value: "Alice".to_string(),
        ttl: None,
    }, &store).await;

    let response = execute(Command::Get { key: "name".to_string() }, &store).await;
    assert_eq!(response, "+Alice\n");
}

#[tokio::test]
async fn get_missing_key_returns_nil() {
    let store = new_store();
    let response = execute(Command::Get { key: "ghost".to_string() }, &store).await;
    assert_eq!(response, "$-1\n");
}

#[tokio::test]
async fn del_removes_key() {
    let store = new_store();
    execute(Command::Set {
        key: "temp".to_string(),
        value: "value".to_string(),
        ttl: None,
    }, &store).await;

    let del_response = execute(Command::Del { key: "temp".to_string() }, &store).await;
    assert_eq!(del_response, ":1\n");

    let get_response = execute(Command::Get { key: "temp".to_string() }, &store).await;
    assert_eq!(get_response, "$-1\n");
}

#[tokio::test]
async fn expired_key_returns_nil() {
    let store = new_store();
    execute(Command::Set {
        key: "short".to_string(),
        value: "lived".to_string(),
        ttl: Some(Duration::from_millis(1)),
    }, &store).await;

    tokio::time::sleep(Duration::from_millis(10)).await;

    let response = execute(Command::Get { key: "short".to_string() }, &store).await;
    assert_eq!(response, "$-1\n");
}

#[tokio::test]
async fn dbsize_counts_active_keys() {
    let store = new_store();
    execute(Command::Set { key: "a".to_string(), value: "1".to_string(), ttl: None }, &store).await;
    execute(Command::Set { key: "b".to_string(), value: "2".to_string(), ttl: None }, &store).await;
    execute(Command::Set { key: "c".to_string(), value: "3".to_string(), ttl: None }, &store).await;

    let response = execute(Command::DbSize, &store).await;
    assert_eq!(response, ":3\n");
}

#[tokio::test]
async fn ping_returns_pong() {
    let store = new_store();
    let response = execute(Command::Ping, &store).await;
    assert_eq!(response, "+PONG\n");
}

#[tokio::test]
async fn overwrite_existing_key() {
    let store = new_store();
    execute(Command::Set {
        key: "count".to_string(),
        value: "1".to_string(),
        ttl: None,
    }, &store).await;
    execute(Command::Set {
        key: "count".to_string(),
        value: "99".to_string(),
        ttl: None,
    }, &store).await;

    let response = execute(Command::Get { key: "count".to_string() }, &store).await;
    assert_eq!(response, "+99\n");
}

#[tokio::test]
async fn exists_returns_1_for_live_key() {
    let store = new_store();
    execute(Command::Set { key: "alive".to_string(), value: "yes".to_string(), ttl: None }, &store).await;
    let response = execute(Command::Exists { key: "alive".to_string() }, &store).await;
    assert_eq!(response, ":1\n");
}

#[tokio::test]
async fn exists_returns_0_for_missing_key() {
    let store = new_store();
    let response = execute(Command::Exists { key: "nope".to_string() }, &store).await;
    assert_eq!(response, ":0\n");
}
