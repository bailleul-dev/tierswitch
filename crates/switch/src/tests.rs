//! The switch, against a fake transport and the in-memory store.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Value, json};
use tierswitch_core::domain::quota::Limits;
use tierswitch_memory::MemoryStore;
use tierswitch_testkit::{FakeClock, FakeTransport};

use super::*;

/// A fake provider answering by (provider host, key): `answers` gives
/// (host, key or `*`, status, body).
fn transport(answers: &'static [(&'static str, &'static str, u16, &'static str)]) -> FakeTransport {
    FakeTransport::new(move |request| {
        let host = request
            .url
            .trim_start_matches("https://")
            .split('/')
            .next()
            .unwrap_or_default()
            .to_owned();
        let key = request
            .headers
            .iter()
            .find(|(n, _)| n == "Authorization")
            .map(|(_, v)| v.trim_start_matches("Bearer ").to_owned())
            .unwrap_or_default();
        let model = request
            .body
            .as_ref()
            .and_then(|b| serde_json::from_slice::<Value>(b).ok())
            .and_then(|b| b["model"].as_str().map(str::to_owned))
            .unwrap_or_default();
        let (status, body) = answers
            .iter()
            .find(|(h, k, _, _)| *h == host && (*k == key || *k == "*"))
            .map_or((500, "no answer"), |(_, _, s, b)| (*s, *b));
        Ok(Response::whole(
            status,
            vec![("content-type".into(), "text/event-stream".into())],
            format!("{body}|{model}"),
        ))
    })
}

/// A paid provider at `host`, its model for `medium` named after it.
fn paid(id: &str, host: &str) -> ProviderSpec {
    ProviderSpec {
        id: id.into(),
        name: id.into(),
        base_url: format!("https://{host}/v1"),
        key_check: KeyCheck::Ping,
        billing: Billing::Paid { credits_url: None },
        tiers: [
            ("small".to_owned(), format!("{id}-small")),
            ("medium".to_owned(), format!("{id}-medium")),
        ]
        .into(),
        ..ProviderSpec::default()
    }
}

/// A free catalogue with one provider, `groq`, and two models: one a
/// request a minute each.
fn free() -> Catalog {
    let model = |id: &str, intelligence| ModelSpec {
        provider: "groq".into(),
        id: id.into(),
        intelligence,
        speed: 1,
        limits: Limits {
            rpm: Some(1),
            ..Limits::default()
        },
        tools: true,
        ..ModelSpec::default()
    };
    let mut groq = paid("groq", "groq.test");
    groq.billing = Billing::Free;
    groq.tiers = BTreeMap::new();
    groq.key_check = KeyCheck::Skip;
    Catalog {
        providers: vec![groq],
        models: vec![model("smart", 1), model("dumb", 9)],
        ..Catalog::default()
    }
}

fn key(provider: &str, secret: &str, second: i64) -> ProviderKey {
    ProviderKey::new(
        provider,
        secret,
        Timestamp::from_second(second).expect("instant"),
    )
    .expect("a key")
}

async fn switch(
    providers: Vec<ProviderSpec>,
    catalog: Catalog,
    keys: Vec<ProviderKey>,
    transport: FakeTransport,
) -> Switch<MemoryStore, FakeTransport> {
    let mut builder = Switch::builder(MemoryStore::new(), transport)
        .catalog(catalog)
        .keys(keys);
    for provider in providers {
        builder = builder.provider(provider);
    }
    let switch = builder.build().await.expect("a switch");
    let names: Vec<String> = switch.providers().iter().map(|p| p.id.clone()).collect();
    switch
        .change(RoutingChange {
            mode: Some(Mode::Ordered),
            enabled: names.into_iter().map(|n| (n, true)).collect(),
            ..RoutingChange::default()
        })
        .await
        .expect("ordered");
    switch
}

async fn body(answer: Result<Answer, SwitchError>) -> String {
    answer
        .expect("an answer")
        .response
        .text()
        .await
        .expect("its body")
}

fn request() -> Value {
    json!({ "model": "ignored", "messages": [], "stream": true })
}

#[tokio::test]
async fn k3_a_refused_key_is_set_aside_and_the_next_provider_answers() {
    let transport = transport(&[
        ("kilo.test", "*", 401, "refused"),
        ("mistral.test", "*", 200, "data: hello"),
    ]);
    let switch = switch(
        vec![paid("kilo", "kilo.test"), paid("mistral", "mistral.test")],
        Catalog::default(),
        vec![key("kilo", "kilo-key", 1), key("mistral", "mistral-key", 1)],
        transport.clone(),
    )
    .await;
    let answer = switch.chat("medium", request()).await;
    assert_eq!(answer.as_ref().map(|a| a.provider.as_str()), Ok("mistral"));
    assert_eq!(body(answer).await, "data: hello|mistral-medium");
    let views = switch.key_views("kilo");
    let resting = views[0].cooldown.as_ref().expect("set aside");
    assert_eq!(resting.model, None, "a refused key, all its models");
    assert_eq!(resting.reason, "auth");
    assert_eq!(
        body(switch.chat("medium", request()).await).await,
        "data: hello|mistral-medium"
    );
    let kilo_calls = transport
        .sent()
        .iter()
        .filter(|r| r.url.contains("kilo.test"))
        .count();
    assert_eq!(kilo_calls, 1, "the key set aside is not tried again");
    assert_eq!(
        switch.chat("large", request()).await.err(),
        Some(SwitchError::NoProvider("large".into())),
        "no provider fills that tier"
    );
}

#[tokio::test]
async fn k1_the_next_key_of_the_same_provider_answers_before_the_next_provider() {
    let transport = transport(&[
        ("mistral.test", "first", 429, "slow down"),
        ("mistral.test", "second", 200, "data: ok"),
    ]);
    let switch = switch(
        vec![paid("mistral", "mistral.test")],
        Catalog::default(),
        vec![key("mistral", "first", 1), key("mistral", "second", 2)],
        transport.clone(),
    )
    .await;
    assert_eq!(
        body(switch.chat("medium", request()).await).await,
        "data: ok|mistral-medium"
    );
    let keys: Vec<String> = transport
        .sent()
        .iter()
        .map(|r| r.headers[0].1.clone())
        .collect();
    assert_eq!(keys, ["Bearer first", "Bearer second"]);
}

#[tokio::test]
async fn k2_a_key_at_its_quota_is_passed_and_the_next_model_tried() {
    let transport = transport(&[("groq.test", "*", 200, "data: ok")]);
    let switch = switch(
        Vec::new(),
        free(),
        vec![key("groq", "only", 1)],
        transport.clone(),
    )
    .await;
    assert_eq!(
        body(switch.chat("medium", request()).await).await,
        "data: ok|smart"
    );
    assert_eq!(
        body(switch.chat("medium", request()).await).await,
        "data: ok|dumb",
        "one request a minute on the smart model: the next one serves"
    );
    assert_eq!(
        switch.chat("medium", request()).await.err(),
        Some(SwitchError::Exhausted),
        "every model of the key is at its quota"
    );
    assert_eq!(transport.sent().len(), 2);
}

#[tokio::test]
async fn k4_a_request_refused_for_itself_is_returned_and_nothing_set_aside() {
    let switch = switch(
        vec![paid("mistral", "mistral.test")],
        Catalog::default(),
        vec![key("mistral", "k", 1)],
        transport(&[("mistral.test", "*", 400, "bad tool schema")]),
    )
    .await;
    assert_eq!(
        switch.chat("medium", request()).await.err(),
        Some(SwitchError::Rejected {
            status: 400,
            body: "bad tool schema|mistral-medium".into()
        })
    );
    assert!(switch.key_views("mistral")[0].cooldown.is_none());
}

#[tokio::test]
async fn a_paid_provider_out_of_credit_rests_a_day_and_the_next_one_answers() {
    let clock = FakeClock::at(Timestamp::from_second(1_800_000_000).expect("instant"));
    let mut builder = Switch::builder(
        MemoryStore::new(),
        transport(&[
            ("openrouter.test", "*", 402, "insufficient credit"),
            ("mistral.test", "*", 200, "data: ok"),
        ]),
    )
    .clock(Arc::new(clock.clone()))
    .keys(vec![key("openrouter", "or", 1), key("mistral", "m", 1)]);
    for provider in [
        paid("openrouter", "openrouter.test"),
        paid("mistral", "mistral.test"),
    ] {
        builder = builder.provider(provider);
    }
    let switch = builder.build().await.expect("a switch");
    switch
        .change(RoutingChange {
            mode: Some(Mode::Ordered),
            ..RoutingChange::default()
        })
        .await
        .expect("ordered");
    assert_eq!(
        body(switch.chat("medium", request()).await).await,
        "data: ok|mistral-medium"
    );
    let resting = switch.key_views("openrouter")[0]
        .cooldown
        .clone()
        .expect("set aside");
    assert_eq!(resting.reason, Failure::Payment.code());
    assert_eq!(resting.model, None, "the whole key");
    assert_eq!(
        resting.until,
        clock.now() + SignedDuration::from_hours(24),
        "a day"
    );
    clock.advance(Duration::from_secs(25 * 3600));
    assert!(switch.key_views("openrouter")[0].cooldown.is_none());
}

#[tokio::test]
async fn a_providers_extra_fields_and_quirks_go_into_every_request() {
    let transport = transport(&[("openrouter.test", "*", 200, "data: ok")]);
    let mut openrouter = paid("openrouter", "openrouter.test");
    openrouter.extra_body = json!({"provider": {"data_collection": "deny"}});
    openrouter.quirks.max_completion_tokens = true;
    let switch = switch(
        vec![openrouter],
        Catalog::default(),
        vec![key("openrouter", "or", 1)],
        transport.clone(),
    )
    .await;
    let mut asked = request();
    asked["max_tokens"] = json!(10);
    switch.chat("medium", asked).await.expect("an answer");
    let sent: Value =
        serde_json::from_slice(transport.sent()[0].body.as_deref().expect("a body")).expect("json");
    assert_eq!(sent["provider"]["data_collection"], "deny");
    assert_eq!(sent["model"], "openrouter-medium");
    assert_eq!(sent["max_completion_tokens"], 10);
    assert!(sent.get("max_tokens").is_none());
}

#[tokio::test]
async fn own_providers_come_first_and_on_catalogue_ones_off() {
    let switch = Switch::builder(MemoryStore::new(), transport(&[]))
        .catalog(free())
        .provider(paid("mistral", "mistral.test"))
        .build()
        .await
        .expect("a switch");
    let routing = switch.snapshot().await;
    let names: Vec<(&str, bool)> = routing
        .providers()
        .iter()
        .map(|p| (p.name.as_str(), p.enabled))
        .collect();
    assert_eq!(names, [("mistral", true), ("groq", false)]);
}

#[tokio::test]
async fn configured_keys_are_taken_once_and_a_key_removed_stays_removed() {
    let store = MemoryStore::new();
    let build = || {
        Switch::builder(store.clone(), transport(&[]))
            .provider(paid("mistral", "mistral.test"))
            .keys(vec![key("mistral", "from-config", 1)])
            .build()
    };
    let first = build().await.expect("a switch");
    let id = first.keys_of("mistral")[0].id();
    assert!(first.remove_key("mistral", &id).await.expect("removed"));
    let again = build().await.expect("a switch");
    assert!(!again.has_keys("mistral"), "not taken again");
}

#[tokio::test]
async fn without_persistent_keys_the_configured_keys_serve_from_memory() {
    let store = MemoryStore::new();
    let switch = Switch::builder(
        store.clone(),
        transport(&[("mistral.test", "*", 200, "ok")]),
    )
    .provider(paid("mistral", "mistral.test"))
    .keys(vec![key("mistral", "from-config", 1)])
    .persistent_keys(false)
    .build()
    .await
    .expect("a switch");
    assert!(switch.has_keys("mistral"));
    assert!(store.keys().await.expect("keys").is_empty(), "nothing kept");
    assert!(matches!(
        switch.add_key("mistral", "another").await,
        Err(KeyError::NotPersistent)
    ));
    assert!(switch.chat("medium", request()).await.is_ok());
}

#[tokio::test]
async fn a_check_pings_a_paid_provider_and_marks_it_down_when_every_key_fails() {
    let switch = switch(
        vec![paid("mistral", "mistral.test")],
        Catalog::default(),
        vec![key("mistral", "bad", 1)],
        transport(&[("mistral.test", "*", 401, "invalid api key")]),
    )
    .await;
    let outcome = switch.check("mistral").await.expect("it has a key");
    assert_eq!(
        outcome,
        Err("HTTP 401: invalid api key|mistral-small".into())
    );
    let routing = switch.snapshot().await;
    assert!(
        routing
            .provider("mistral")
            .is_some_and(|p| p.health.is_down())
    );
    assert_eq!(switch.check("groq").await, None, "unknown or keyless");
}

#[tokio::test]
async fn a_compound_key_puts_its_account_in_the_address() {
    let transport = transport(&[("acc-1.cf.test", "tok", 200, "data: ok")]);
    let mut cloudflare = paid("cloudflare", "{account}.cf.test");
    cloudflare.compound_key = true;
    let switch = switch(
        vec![cloudflare],
        Catalog::default(),
        vec![key("cloudflare", "acc-1:tok", 1)],
        transport.clone(),
    )
    .await;
    assert!(switch.chat("medium", request()).await.is_ok());
    assert!(
        transport.sent()[0]
            .url
            .starts_with("https://acc-1.cf.test/")
    );
    assert!(matches!(
        switch.add_key("cloudflare", "no-account").await,
        Err(KeyError::NotCompound(_))
    ));
}

#[test]
fn a_failure_is_said_in_a_line() {
    assert_eq!(failure(401, ""), "HTTP 401");
    assert!(failure(402, &"x".repeat(500)).len() < 230);
    let body = merged(
        json!({"model": "m"}),
        &json!({"provider": {"sort": "price"}}),
    );
    assert_eq!(body["provider"]["sort"], "price");
    assert_eq!(merged(json!({"a": 1}), &Value::Null), json!({"a": 1}));
}

#[tokio::test]
async fn the_stored_catalogue_is_the_base_with_its_entries_and_findings() {
    let store = MemoryStore::new();
    let mut slower = free().models[1].clone();
    slower.enabled = false;
    store.put_model(&slower).await.expect("an entry");
    let mut codex = paid("codex", "codex.test");
    codex.kind = Kind::Responses;
    store.put_provider(&codex).await.expect("an entry");
    store
        .record_finding(&Finding {
            provider: "groq".into(),
            model: "new".into(),
            verdict: Verdict::Works {
                tools: true,
                vision: true,
            },
            checked_at: Timestamp::from_second(1).expect("instant"),
        })
        .await
        .expect("a finding");
    let now = Timestamp::from_second(2).expect("instant");
    let catalog = stored_catalog(free(), &store, now)
        .await
        .expect("catalogue");
    let models: Vec<(&str, bool)> = catalog
        .models
        .iter()
        .map(|m| (m.id.as_str(), m.enabled))
        .collect();
    assert_eq!(models, [("smart", true), ("dumb", false), ("new", true)]);
    let switch = Switch::builder(store, transport(&[]))
        .catalog(catalog)
        .build()
        .await
        .expect("a switch");
    let ids: Vec<&str> = switch.providers().iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["groq"], "a Responses provider is not routed");
    let routed: Vec<&str> = switch
        .catalog()
        .models
        .iter()
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(
        routed,
        ["smart", "new"],
        "a model switched off is not routed"
    );
}
