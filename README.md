# tierswitch

Switch among language model providers, free and paid, from Rust.

A request names a tier (`small`, `medium`, `large`…), not a model. The
switch picks providers in the order you set, then each of their models and
keys. It books each key's free quotas, sets aside a key or model that fails
for as long as the failure says (a refused key an hour, a paid account out
of credit a day, rate limits on a ladder), falls back before anything was
returned, and hands the provider's answer back as a stream, as it came.

- OpenAI Chat Completions, to any provider that speaks it.
- Free tiers of many providers (the catalogue of
  [tiersurf](https://github.com/bailleul-dev/tiersurf), itself from
  [freellmapi](https://github.com/tashfeenahmed/freellmapi)), and paid ones
  (Mistral, OpenRouter, Requesty, Kilo, Eden AI), each with its model for
  every tier.
- Several keys per provider; keys added at run time, kept in the store.
- Three modes: one provider, ordered fallback, round robin.
- Health checks, per key.

## Use

```toml
[dependencies]
tierswitch = { git = "https://github.com/bailleul-dev/tierswitch", tag = "v0.1.0" }
tierswitch-catalog = { git = "https://github.com/bailleul-dev/tierswitch", tag = "v0.1.0" }
tierswitch-sqlite = { git = "https://github.com/bailleul-dev/tierswitch", tag = "v0.1.0" }
tierswitch-reqwest = { git = "https://github.com/bailleul-dev/tierswitch", tag = "v0.1.0" }
```

```rust
let switch = Switch::builder(
    SqliteStore::open(SqliteConnectOptions::new().filename("models.sqlite").create_if_missing(true)).await?,
    ReqwestTransport::new("my-app")?,
)
.catalog(tierswitch_catalog::builtin()?)
.keys(vec![ProviderKey::new("mistral", &key, Timestamp::now()).unwrap()])
.build()
.await?;
let switch = Arc::new(switch);
tierswitch::keep_checking(switch.clone());

let answer = switch
    .chat("medium", json!({"messages": [{"role": "user", "content": "Bonjour"}], "stream": true}))
    .await?;
// answer.provider, answer.model, answer.response (status, headers, body stream)
```

See `crates/switch/examples/basic.rs`.

### Providers

- `catalog(…)` sets the providers to route among. `tierswitch_catalog::builtin()`
  is the free catalogue and the paid providers; `free()` and `paid()` are each
  half. A `Catalog` is plain data: build your own, or add to one with
  `Catalog::merged`.
- `provider(spec)` adds a provider of your own, or one of the catalogue set
  your way (another base URL, other models per tier, extra body fields). It
  comes before the catalogue's in a new order, and is on. A catalogue
  provider comes in off: turn it on with `change`.
- A provider with `tiers` uses its model for the tier asked. One without
  takes its catalogue models: none for `embed`, the fastest first for
  `small`, the smartest first otherwise.
- `extra_body` is added to every request: OpenRouter's and Kilo's paid
  entries refuse hosts that keep what they are sent
  (`provider.data_collection = "deny"`); set `"allow"` to reach their free
  models.

### Keys

- `keys(…)` gives keys from your configuration. With persistent keys (the
  default), each is taken in the store once: removed later, it stays
  removed. `persistent_keys(false)` keeps them in memory only, and refuses
  `add_key`: say so when your store cannot hold secrets.
- Keys are stored as they are. Open SQLite with a key (SQLCipher) through the
  `SqliteConnectOptions` you pass, or keep the file otherwise protected.
- A cooldown's `reason` is a stable code (`auth`, `payment`, `rate_limited`…,
  see `Failure::code`): say it in your own words.

### Errors

`chat` answers `SwitchError::NoProvider` (no provider on, with a key, fills
the tier), `Exhausted` (every key at its quota or set aside), `Rejected`
(the request itself was refused: the provider's status and body), or
`Upstream` (every attempt failed: the last status and body).

## Your own adapters

Everything outside is a port of `tierswitch-core::application`, with a
reference adapter:

| Port | Reference adapters |
|---|---|
| `RoutingStore`, `KeyStore`, `Ledger` (the store) | `tierswitch-sqlite`, `tierswitch-memory` |
| `Transport` (how a request reaches a provider) | `tierswitch-reqwest` |
| `Clock` | `SystemClock` |

Write your own by implementing the trait, and run its conformance suite from
`tierswitch-testkit`:

```rust
tierswitch_testkit::conformance_tests!(MyStore::open().await.unwrap());
tierswitch_testkit::transport_conformance_tests!(MyTransport::new());
```

`crates/testkit/tests/custom_adapter.rs` writes one of each.
`tierswitch-testkit` also has a `FakeTransport` and a `FakeClock` to test
your code with.

## Invariants

Each is tested under its name.

- R1: a provider the user disabled is never a candidate.
- R2: a provider that is down is a candidate only when no other is up.
- R3: the default mode offers one provider, never more.
- R4: round robin starts each request at the next provider.
- R5: the order holds every known provider once, and only them.
- K1: a request tries the next key of a provider, then its next model, then
  the next provider.
- K2: a key at one of its quotas is passed over.
- K3: a key or model that fails is set aside for as long as the failure
  says, and not tried meanwhile.
- K4: a request refused for itself is returned as it was refused, and sets
  nothing aside.

## Develop

`make check`: format, clippy with warnings as errors, every test.

## Licence

MIT. The free catalogue comes from tiersurf and freellmapi, both MIT.
