//! A switch over the reference adapters: SQLite for the store, reqwest for
//! the transport, the built-in catalogue (free and paid providers), and a
//! Mistral key from the environment.
//!
//! `MISTRAL_API_KEY=… cargo run --example basic`

use std::sync::Arc;

use jiff::Timestamp;
use serde_json::json;
use sqlx_sqlite_options::options;
use tierswitch::{ProviderKey, Switch, keep_checking};
use tierswitch_reqwest::ReqwestTransport;
use tierswitch_sqlite::SqliteStore;

mod sqlx_sqlite_options {
    //! The SQLite file to keep the routing and keys in.
    pub fn options() -> tierswitch_sqlite::SqliteConnectOptions {
        tierswitch_sqlite::SqliteConnectOptions::new()
            .filename("tierswitch.sqlite")
            .create_if_missing(true)
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let keys = std::env::var("MISTRAL_API_KEY")
        .ok()
        .and_then(|raw| ProviderKey::new("mistral", &raw, Timestamp::now()))
        .into_iter()
        .collect();
    let switch = Switch::builder(
        SqliteStore::open(options()).await?,
        ReqwestTransport::new("tierswitch-example")?,
    )
    .catalog(tierswitch_catalog::builtin()?)
    .keys(keys)
    .build()
    .await?;
    let switch = Arc::new(switch);
    keep_checking(switch.clone());
    let answer = switch
        .chat(
            "small",
            json!({"messages": [{"role": "user", "content": "Say hello in French."}]}),
        )
        .await?;
    println!("{} ({}):", answer.provider, answer.model);
    println!("{}", answer.response.text().await?);
    Ok(())
}
