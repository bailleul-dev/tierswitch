# tierswitch

Switch among language model providers, free and paid, from Rust.

A request names a tier (`small`, `medium`, `large`…), not a model. The
switch picks providers in the order you set, then each of their models and
keys. It books each key's free quotas, sets aside a key or model that fails
for as long as the failure says (a refused key an hour, a paid account out
of credit a day, rate limits on a ladder), falls back before anything was
returned, and hands the provider's answer back as a stream, as it came.

- OpenAI Chat Completions, to any provider that speaks it.
- The reference catalogue of providers (`tierswitch-catalog`): the free
  tiers of many providers, their chat and embedding models (first
  transcribed from [freellmapi](https://github.com/tashfeenahmed/freellmapi)),
  and paid ones (Mistral, OpenRouter, Requesty, Kilo, Eden AI), each with
  its model for every tier. Its files are the canonical ones: other
  projects, [tiersurf](https://github.com/bailleul-dev/tiersurf) included,
  read them from here.
- A project's own catalogue entries and what a probe of the providers
  found, kept in the store and laid over the catalogue.
- Several keys per provider; keys added at run time, kept in the store.
- Three modes: one provider, ordered fallback, round robin.
- Health checks, per key.

## Use

```toml
[dependencies]
tierswitch = { git = "https://github.com/bailleul-dev/tierswitch", tag = "v0.3.0" }
tierswitch-catalog = { git = "https://github.com/bailleul-dev/tierswitch", tag = "v0.3.0" }
tierswitch-sqlite = { git = "https://github.com/bailleul-dev/tierswitch", tag = "v0.3.0" }
tierswitch-reqwest = { git = "https://github.com/bailleul-dev/tierswitch", tag = "v0.3.0" }
# or, in place of tierswitch-sqlite:
tierswitch-postgres = { git = "https://github.com/bailleul-dev/tierswitch", tag = "v0.3.0" }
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

- `catalog(…)` sets the providers to route among; the switch keeps those it
  can route (`Catalog::routable`: Chat Completions, streamed, models
  switched on). `tierswitch_catalog::builtin()` is the whole catalogue,
  free and paid; `free()` and `paid()` are each half. The catalogue also
  says what the switch does not use (Responses and Puter providers,
  keyless ones, embedding models, models switched off): for a project that
  needs them. A `Catalog` is plain data: build your own, or add to one with
  `Catalog::merged`.
- Your own entries — a provider, a model the catalogue lacks, one switched
  off, quotas corrected — are kept in a `CatalogStore`, and what a probe of
  the providers found (a model works, is unfit or gone) in a
  `FindingStore`. `tierswitch::stored_catalog(builtin()?, &store, now)`
  lays the entries over the catalogue (`Catalog::overlaid`) and applies the
  findings (`discovery::effective`: a bad verdict is forgotten after a
  week).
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
- Keys are stored as they are, unless the store seals them. On Postgres,
  `PostgresStore::sealing(sealer)` keeps them sealed by a `KeySealer` of
  yours (`seal` and `open`, with your cipher and your key), and seals those
  it kept as they were; a key is still known by its own id. Give the store
  its own role and protect the database all the same. Open SQLite with a
  key (SQLCipher) through the `SqliteConnectOptions` you pass, or keep the
  file otherwise protected.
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
| `RoutingStore`, `KeyStore`, `Ledger` (the store) | `tierswitch-sqlite`, `tierswitch-postgres`, `tierswitch-memory` |
| `CatalogStore`, `FindingStore` (a project's catalogue) | `tierswitch-sqlite`, `tierswitch-postgres`, `tierswitch-memory` |
| `Catalog` (data, not a port) | `tierswitch-catalog`, compiled in |
| `Transport` (how a request reaches a provider) | `tierswitch-reqwest` |
| `Clock` | `SystemClock` |

Write your own by implementing the trait, and run its conformance suite from
`tierswitch-testkit`:

```rust
tierswitch_testkit::conformance_tests!(MyStore::open().await.unwrap());
tierswitch_testkit::catalog_conformance_tests!(MyStore::open().await.unwrap());
tierswitch_testkit::transport_conformance_tests!(MyTransport::new());
```

`crates/testkit/tests/custom_adapter.rs` writes one of each.
`tierswitch-testkit` also has a `FakeTransport` and a `FakeClock` to test
your code with.

### Postgres

`PostgresStore::open(options)` keeps its tables, and its migrations'
record, in a schema of its own, `tierswitch` (`open_in(options, "name")`
for another): it can share a database with your tables, and several
switches may share one store. `with_pool(pool)` takes a pool whose
`search_path` names the schema.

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

`make check`: format, clippy with warnings as errors, every test. With
`TIERSWITCH_POSTGRES_URL` set to a database you can write to, it runs the
Postgres conformance suite too (each test in a schema of its own); CI does,
against a Postgres service.

```sh
docker run -d --rm --name tierswitch-pg -e POSTGRES_PASSWORD=tierswitch -p 127.0.0.1:55439:5432 postgres:17-alpine
TIERSWITCH_POSTGRES_URL=postgres://postgres:tierswitch@127.0.0.1:55439/postgres make check
```

## Licence

MIT. The free catalogue was first transcribed from freellmapi, MIT.
