# Authenticated authoritative multiplayer

## Internet transport setup

`Server::bind_secure(config, ServerSecurity)` and
`Client::connect_secure(config, ClientSecurity)` use rustls TLS 1.3 over TCP.
Server certificate chain, validity and DNS name/IP SAN are verified against the
client's explicitly supplied trust roots. Every client must prove possession of a
private key for a certificate trusted by the server. The server then invokes a
required native `Fn(PeerId, &[CertificateDer]) -> bool` policy exactly once with
the verified certificate chain. The policy must authorize the participant for
this application/session, for example by matching a pinned certificate to an
account allowlist. CA membership alone need not grant gameplay access. The peer
ID lets native policy maintain its own account mapping; certificate/account data
is never placed in engine events or reports. Policy must be fast and nonblocking.

Create `ServerSecurity::new(server_chain, private_key, client_roots, policy)` and
`ClientSecurity::new(server_name, server_roots, client_chain, private_key)` from
native configuration or a host secret store. Inputs are owned DER certificates
and `PrivateKeyDer` keys, re-exported by `engine-network`. Config types deliberately
have no Debug/Serialize. `from_rustls_config` accepts a caller-built rustls config
whose verifier becomes trusted configuration while the endpoint still enforces
ALPN, TLS 1.3, no 0-RTT/resumption and policy; see
[network transports](networking-transport.md#caller-supplied-rustls-configurations).
Keys, certificate contents and account identifiers never belong in authored
scene data, MCP parameters, snapshots or logs. A native game configuration
callback can select credentials by a nonsecret deployment profile, then attach
the endpoint through the usual runtime API. Native configuration/build/exec
tooling remains the setup path; there is no secret-bearing MCP transport tool.

Secure endpoints require ALPN `rust-game-engine/1`, disable session resumption
and 0-RTT, and never retry using plaintext. `Client::from_secure_stream` accepts
a host-connected TCP stream while preserving the same verification. TCP connect
is bounded by `connect_timeout`; TLS progresses asynchronously through `poll`.
No Connected event, ownership grant, snapshot publication to that peer, or input
delivery occurs until server TLS verification and application policy both pass.
Client Connected requires the authenticated server's welcome. `Authenticated`
events precede Connected on both secure endpoints. Pending sockets count against
the peer cap but are excluded from `peer_ids()` and `assign_owner`.

Run `cargo run -p engine-network --example secure_loopback` for a complete
encrypted input/snapshot exchange. Its identities are generated afresh in memory
using rcgen and are strictly synthetic. Production certificate issuance,
provisioning, trust distribution, key protection and rotation remain host duties.

## Explicit trusted-LAN transport

`engine-network` is an opt-in Rust library. Creating an engine does not open a
socket. `Server::bind(ServerConfig::default())` listens on an OS-assigned loopback
port; choose an explicit address to expose it to a trusted LAN. Clients connect
with `ClientConfig::new(server.local_addr()?)`. Connection establishment blocks
only up to the configurable timeout; subsequent polling uses nonblocking TCP.
Dropping/disconnecting an endpoint closes its owned sockets. There are no worker
threads or global services. `Client::from_stream` accepts a host-established TCP
connection and takes ownership; internal framing is independently exercised with
injected partial-read/write transports.

## Authority and application integration

1. Poll the server and clients regularly using `PollBudget::default()` or smaller
   budgets. Wait for `Connected(peer_id)`; IDs are assigned by the server, unique
   within that server lifetime, and are not authentication credentials.
2. The server application calls `assign_owner(entity_id, peer_id)` for each
   controllable entity. This grants input permission; it does not spawn an entity.
3. A client calls `send_input(InputCommand { tick, entity_id, movement, buttons })`.
   Movement components must be finite and in [-1, 1]. Commands express intent,
   never authoritative transforms. Unknown JSON fields, including transform
   injection in input, are rejected. The server exposes authorized commands as
   `ServerEvent::Input`; the simulation must apply its own movement speeds,
   collision rules, button semantics and game-specific authorization.
4. The server publishes a complete `Snapshot { tick, entities }` after simulation.
   Each entity has a stable string ID, translation, xyzw unit quaternion, scale,
   and velocity. Transforms must be finite with magnitude at most 1e12. Clients
   validate and atomically replace the full entity set. Missing IDs despawn;
   previously absent IDs spawn. Ownership grants remain explicit server state;
   revoke grants when deleting entities. Disconnect revokes every grant for that
   peer. A snapshot never grants authority.
5. `client.state().sample(render_tick)` linearly interpolates translation, scale,
   and velocity and spherically interpolates quaternion rotation between the last
   two snapshots. Sampling is clamped, with no extrapolation. New entities appear
   immediately; despawned entities never reappear during interpolation. Sampled
   snapshots retain the latest authoritative tick; render_tick is in simulation
   ticks, usually one publication interval behind the server. Apply sampled data
   to local scene objects using stable IDs. This crate does not own an ECS/world.

Snapshot ticks strictly increase. Accepted input ticks strictly increase per
peer (one aggregate input command per peer per simulation tick), and may lead the
latest published server tick by at most `max_input_tick_lead` (default 256).
Foreign ownership, replay and excessive future input produce `InputRejected`;
malformed/direction-invalid messages disconnect the peer. The application should
aggregate controls or assign separate peers if it needs a different input model.
Client input ticks are checked locally as well; server checks protect raw clients.
Late joins receive subsequent full snapshots; the server does not retain/replay
the last broadcast. The server must continue publishing state for idle observers.

`send_input`, `send_heartbeat` and `publish_snapshot` queue work; `poll` transmits
it. Clients should queue heartbeat frames well within idle_timeout when they have
no inputs. A complete valid frame refreshes idle activity; partial byte trickles
do not. Servers should publish periodic snapshots so clients see activity. The
caller owns scheduling and simulation tick rate. No network call sleeps in poll.

## Resource and failure contract

Defaults: 16 peers, 1024 entities/ownership grants, 128 UTF-8 bytes per ID, 256 KiB
JSON frame, 32 queued frames and 1 MiB queued serialized bytes per connection.
Limits are validated on construction. IDs are nonempty and exclude control
characters. Duplicate IDs and non-unit rotations are rejected. Each receive
buffer holds at most one bounded frame. Encoding uses a capped writer so an
oversized snapshot fails without constructing an unbounded serialized buffer.
A four-byte big-endian unsigned payload length precedes each UTF-8 JSON message
or binary `MessageEndpoint` data frame.
The server sends a version-2 welcome before snapshots; endpoints reject unexpected
message directions and versions. The first `poll` latches an endpoint to either
the replication-event API or `MessageEndpoint::poll`; a message the latched API
cannot represent disconnects the peer and nothing is retained for the other API
([details](networking-transport.md#tcp-implementation)). TCP preserves
reliable ordered delivery, with head-of-line blocking. Loss and latency simulation is available through
`ConditionedEndpoint` ([network transports](networking-transport.md#network-simulation)).

PollBudget bounds messages parsed per connection, bytes read per connection,
bytes written per connection, and connection acceptance attempts. Values are
clamped to Limits; total server work scales with the capped peer count. Zero byte
budgets do no socket reads/writes. Zero acceptance budget accepts no connections.
Poll checks idle timeouts even with zero I/O budgets. OS socket buffers and kernel
listen backlog are outside these application memory caps. Partial reads/writes
and WouldBlock preserve framing; malformed, oversized, closed, idle or failed
connections close and emit Disconnected. Server listener/setup failures return
Result errors. Disconnection does not clear the client's last snapshot, allowing
the application to display frozen state while handling the event.

Queue insertion never evicts or silently drops state. `QueueFull` is explicit;
snapshot publication is atomic across all current peers and does not advance the
published tick on failure. Retry after polling, reduce publication frequency, or
explicitly disconnect a slow peer. A failed send does not advance client tick.
The same published tick cannot be reused after a successful broadcast. Caller-
provided limits are trusted configuration and can intentionally raise memory use.

## Threat model, deployment limits and design choice

The TLS path protects gameplay confidentiality/integrity against passive capture
and active network tampering, authenticates the server name and client key, and
rejects clients outside native application policy. TLS record replay fails
authentication; application replay still faces the shared increasing-tick check.
Authenticated malicious participants remain untrusted for ownership, directions,
frame lengths, movement and snapshot validation. An authorized participant sees
all published entities: this is not interest management or protection from a
compromised authorized endpoint. Never put secrets in snapshots.

The original `bind`, `connect` and `from_stream` APIs remain explicit plaintext
trusted-LAN operations. They provide no transport encryption/authentication and
must not be used on untrusted networks. Status differentiates
`trusted_lan_plaintext` from `mutual_tls13`; there is no mode negotiation/downgrade.

TLS bounds add to the shared frame/queue limits: by default a 5-second absolute
handshake deadline, 128 KiB of incoming handshake bytes, eight read/process and
eight write steps per peer per poll, 2 MiB of received TLS bytes per second and
256 complete messages per second. `SecurityLimits` configures these trusted
deployment choices. Fixed one-second windows allow two adjacent bursts at the
boundary. Exceeding a cap closes the peer, including a valid but overactive
participant. Budgets count ciphertext socket bytes separately from bounded
plaintext framing work; each direction stays within `PollBudget.max_bytes`.
TLS sets a 64 KiB application-data buffering limit through rustls's writer per
peer. TLS record overhead and handshake/control records are additional, as are
rustls's bounded incoming record and handshake buffers. TLS cryptographic
steps have bounded input/iteration counts, not a hard wall-clock deadline.
Even with zero I/O budgets, handshake and idle deadlines expire. Valid complete
messages refresh idle time, never partial byte trickles. Large frames drain over
multiple polls; queue backpressure is explicit.

These controls bound retained connections and work per call, not global Internet
DoS. An attacker can occupy pending slots, reconnect to reset per-connection rate
windows, consume TLS cryptographic CPU and saturate OS/network resources. Use an
appropriate firewall, connection admission/rate controls and monitored host
deployment for public exposure. Native policy execution is trusted application
code and is outside the transport work budget. Its failures must fail closed;
do not perform blocking network/disk lookups inside it. Certificate expiry and
trust checks happen at handshake, not continuously. The host must track
revocation/rotation and disconnect admitted peers whose authorization changes;
there is no online revocation fetch or automatic account service.
Native runtime callbacks can call `disconnect_peer(world, peer_id)` to close a
server peer and remove its grants, or use `Server::disconnect` before attachment.

No matchmaking, NAT traversal, reconnect/session recovery or anti-cheat assurance is
implemented in this legacy snapshot protocol. Delta compression, prediction and rollback live in
the lane-based stack (`engine-net-replication`, `engine-net-predict`), which the runtime adapter
drives in [delta mode](#delta-mode-endpoints-and-components). Internet use of the snapshot
protocol requires a reachable TCP listener or host-supplied connection, and TCP head-of-line
latency remains. The separate `engine-net-quic` `MessageEndpoint` transport provides per-lane
streams, datagrams and congestion control ([network transports](networking-transport.md)). The
native target scope is Windows, Linux and macOS; browser/mobile/console transports are outside
this implementation.

TLS on the existing framed TCP path preserves authority and runtime contracts
while using a maintained cryptographic implementation. QUIC/UDP needed new
reliability, scheduling and congestion contracts, now provided by the
transport-neutral `MessageEndpoint` and `engine-net-quic`; a bespoke crypto
wrapper would create avoidable verification risk. The pure snapshot model and owned
stream entry point keep simulation and connection setup independent. Dependency
API references: [rustls Connection](https://docs.rs/rustls/0.23.46/rustls/enum.Connection.html)
and [WebPkiClientVerifier](https://docs.rs/rustls/0.23.46/rustls/server/struct.WebPkiClientVerifier.html).

## Verification

`cargo test -p engine-network` covers real ephemeral loopback sockets with two
clients, server-assigned identities, allowed/foreign input, replay/future tick
rejection, transform injection, full-set spawn/despawn, interpolation, peer/queue
caps, zero budgets, idle teardown, oversized frames, and injected byte-at-a-time
framing/partial writes. Tests own/drop all sockets and use no external service.
`cargo clippy -p engine-network --all-targets -- -D warnings` and
`cargo fmt -p engine-network --check` cover the crate's static gates. Workspace
integration and platform-specific network deployment remain separate checks.
The secure suite adds real mutual TLS sockets, wrong roots/name/client identity,
missing certificates, denied native policy, plaintext downgrade attempts,
encrypted record capture/replay, raw authenticated input replay/ownership and
transform injection, oversized frames, pending caps, zero/tiny budgets, handshake
deadlines/byte caps, rate rejection and disconnect cleanup. All certificates and
private keys are synthetic and generated in test memory.

## Runtime attachment and callbacks

`engine_project::networking` adapts the transport to authored ECS entities.
`engine.NetworkReplica` is version 1 with `{ "authority": "server" }` or
`{ "authority": "remote" }` data. The shared catalog includes this builtin
descriptor automatically, and `Runtime` registers its native adapter before
hydration. Do not redeclare it or register it again in game configuration.
The descriptor requires `Transform`. Merely
loading that metadata does not establish a session. Native game configuration
explicitly creates a `Server` or `Client` and passes it to `attach_server` or
`attach_client` with `NetworkSettings` before startup. `NetworkSession` owns the
endpoint as an ECS resource; `status(world)` and the optional runtime snapshot
`network` field report its role, peers, snapshot
progress, accepted/rejected input counts and last failure. `NetworkVelocity` is
optional native velocity metadata for the replicated pose.
Reports also include the nonsecret `security` mode and `pending_peers` count.
Only admitted peers appear in reports. Secure attachment emits
`network.authenticated` with peer_id through the same bounded callback/event
path used by headless/MCP runtime execution. It includes no certificate or key.

Server input polling emits targeted `network.input` events containing peer_id,
tick, entity_id, movement and buttons. Registered game event callbacks determine
how inputs affect authoritative state. Without a callback, an accepted input
cannot move an entity. `assign_owner(world, id, peer_id)` is restricted to existing
server-authoritative replicas. Call `revoke_owner(world, id)` before deleting or
reassigning gameplay ownership. Connected/disconnected, rejected-input and client
snapshot events use the same bounded engine event system and are available to
headless/MCP event reporting. Callbacks can use `send_input(world, command)` on a
client. Runtime polling automatically queues client heartbeats.

The server captures only `server` replicas after simulation. Clients only apply
IDs explicitly authored as `remote` in their initial scene. These local authored
templates determine visual/custom components for respawn; the network carries no
code, asset references, component definitions or arbitrary entity templates.
Unknown incoming IDs are ignored. Full snapshots remove absent remote entities
and recreate eligible templates when their IDs reappear. Local entities and their
scripts are preserved. The allowlist is fixed at attachment; registering arbitrary
dynamic prefab templates is not implemented. A remote ID taken over by a local
entity causes a visible error instead of overwriting it.

Replicas currently require root-level TRS; parenting is rejected rather than
silently converting sheared hierarchy matrices. Remote replicas cannot have
scripts, script ownership, local children, or any `engine.PhysicsBody2D`,
`engine.PhysicsBody3D`, `engine.AnimationPlayer`, or `engine.NavigationAgent` pose
writer. Runtime guards run before startup callbacks, polling, and post-update
simulation, as well as before applying remote poses.
`NetworkSettings` sets per-peer poll budgets, simulation tick duration, and client
interpolation delay. Invalid application poses or transport errors propagate as
runtime errors; bounded queues are never silently dropped.

`Runtime` automatically validates after typed hydration before callbacks, polls
before event dispatch/scripts, captures authoritative poses after simulation
and before extraction, and closes sockets on shutdown (including failed ticks).
The adapter's `validate`, `before_step`, `after_step` and `shutdown` functions
remain available to custom hosts; games using `Runtime` must not call them a
second time. Network input received by polling can dispatch in the same tick;
events emitted by callbacks retain the ordinary next-tick queue behavior.
Sessions are scoped to one scene because the wire protocol has no scene
namespace. Both native and runtime scene-request APIs reject attached sessions
until `detach(world)` closes them, including disconnected but still attached
endpoints. Detachment and shutdown preserve the final status report.

`cargo test -p engine-project --test network -- networking::` exercises two real runtimes with
loopback TCP, input callbacks, local script preservation, full-set remote
spawn/despawn, unknown-ID filtering, script authority conflicts, opt-in loading,
scene-transition guards, and shutdown disconnects through ordinary runtime ticks.
The runtime suite also runs TLS authorization, status/authentication events and
authoritative input callbacks followed by remote pose replication and disconnect.

## Delta mode, endpoints and components

The runtime adapter has two modes, selected by `NetworkSettings::mode`:

| Mode | Transport | Wire |
| --- | --- | --- |
| `Snapshot` (default) | TCP `Server`/`Client` through `attach_server`/`attach_client` | whole-snapshot JSON, the legacy event API described above |
| `Delta` | any `MessageEndpoint` | [`engine-net-replication`](networking-replication.md) deltas on `Lane::REPLICATION`, RPCs on `Lane::RPC`, input on `Lane::INPUT`, voice on `Lane::VOICE` |

`attach_endpoint_server(runtime, Box<dyn MessageEndpoint + Send>, settings)` and
`attach_endpoint_client` accept a TCP `Server`/`Client`, a `QuicServer`/`QuicClient`
(see [network transports](networking-transport.md)) or any wrapper; endpoint attachment is always
`Delta`, and `attach_server`/`attach_client` take the same path when
`settings.mode == NetworkMode::Delta`. The endpoint is driven through
`MessageEndpoint::poll` (the TCP poll-API latch from the transport page applies), and
`NetworkSettings::conditions` wraps it in a `ConditionedEndpoint` so loss, latency, jitter,
duplication, reordering and bandwidth limits apply to received traffic; give both runtimes
conditions to impair both directions. `set_conditions(world, Option<NetworkConditions>)` swaps
the simulation at runtime (events still held by the previous simulator are discarded). Keys and
certificates are created natively (`QuicServerSecurity::new`, `from_rustls_config`, ...) and handed
over inside the endpoint; they never appear in settings, scene data or MCP.

A delta-mode server replicates every authored `server` replica after each simulation step. The
stable string ID travels once with the spawn (`engine.id`); the pose properties `position`,
`rotation`, `scale` and `velocity` are delta-compressed against per-peer acknowledged baselines
(rotation is quantized to 12-bit smallest-three, the rest is exact `f32`), and every peer has a hard
byte budget per tick (`NetworkSettings::bytes_per_second`). The string-ID to `NetId` map stays
inside the session. A client reacts only to IDs it authored as `remote` templates and spawns and
despawns them from those templates exactly as in snapshot mode: unknown IDs are ignored, the
single-writer and template checks are unchanged, and a malformed or schema-mismatched packet is
counted (`counters.malformed_packets`) and never applied. A peer that sends more than 64 malformed
packets is disconnected. Client smoothing (`remote_smoothing_hz`, 0 = snap) blends toward the latest
authoritative pose. The client's own server-assigned peer ID is not visible through
`MessageEndpoint`, so `NetworkStatus::peer_id` is `None` in delta mode; read peer IDs from the
server's `peers` or the `network.connected` event. Server and client must use the same
`max_entities`, `rpc_calls_per_second` and `state_properties`; the report's
`replication.schema_hash` must be equal on both ends.

### Authored components

| Component | Fields | Purpose |
| --- | --- | --- |
| `engine.NetworkReplica` | `authority: server\|remote` | pose authority (both modes), see above |
| `engine.NetworkReplication` | `priority` 0.1..16 (snapped to 0.25, 0.5, 1, 2, 4 or 8), `relevance: always\|spatial\|owner_only`, `max_update_hz` (0 = every tick) | per-entity delta rules; requires `engine.NetworkReplica`. `spatial` entities reach peers whose view sphere contains them; `owner_only` entities are not replicated until `assign_owner` grants an owner. Changing the rule at runtime respawns the entity for its peers. `max_update_hz` throttles pose writes on the server |
| `engine.NetworkHitboxes` | `layers` (non-zero bitmask), `hitboxes[]` of `sphere`/`capsule`/`box` with `part` | lag-compensation volumes (requires Transform), recorded every tick |
| `engine.NetworkVoice` | `channel`, `proximity_distance` (0 = session distance) | voice participant; the peer that owns the entity speaks from its position |
| `engine.NetworkSession` | `mode`, `conditions`, `bytes_per_second`, `view_radius`, `max_entities`, `rpc_calls_per_second`, `property_events`, `remote_smoothing_hz`, `lag_rewind_ticks`, `history_ticks`, `voice{...}` | singleton project defaults; no Transform required, at most one per scene |

All four new components are catalog components: schema-validated by `component_set`, listed by
`component_schema`, and checked again with typed validation when a project loads (out-of-range
priority or rate, unknown relevance, empty or invalid hitboxes, bad conditions, a second session
component, a replication rule without a replica). `NetworkSettings::from_scene(scene)` /
`from_runtime(&runtime)` turn `engine.NetworkSession` into settings; native code adjusts the value
and passes it to `attach_*`. This is how conditions and replication defaults set through MCP reach
headless runs.

### Peers, views, RPCs, state and events

- `assign_owner`, `revoke_owner` and `disconnect_peer` behave as in snapshot mode; ownership also
  sets the replication owner (`owner_only` visibility, ownership-checked RPCs) and the voice position.
- A peer's interest sphere is `NetworkSettings::view_radius` around its first owned entity;
  `set_peer_view(world, peer, Some(center), radius)` pins a center and a per-peer radius (`None`
  releases the center). Spatial entities outside the sphere (plus 10 % hysteresis) are never
  encoded for the peer; re-entering sends the full current state.
- Input uses the same `send_input(world, InputCommand)` on `Lane::INPUT` with the snapshot-mode
  rules (ownership, finite movement in [-1, 1], strictly increasing tick, bounded tick lead) and
  raises `network.input` / `network.input_rejected`.
- RPCs carry a name (at most 64 bytes) and a JSON payload (at most 768 bytes). Client:
  `rpc_to_server(world, ClientRpcTarget::{Session | Entity(id) | Owned(id)}, name, &json)`. The
  server validates rate (`rpc_calls_per_second` per peer), visibility, ownership and argument shape
  and raises `network.rpc` `{peer_id, name, entity_id, owned, payload}` targeted at the entity;
  rejections raise `network.rpc_rejected` and count in telemetry.
  `NetworkSettings::rpc_allowlist` restricts which names become events. Server:
  `rpc_to_clients(world, RpcRecipient::{Peer | Owner | Relevant}, name, entity, &json)` raises
  `network.rpc` on clients. Treat every payload as untrusted data.
- `NetworkSettings::state_properties` declares custom replicated properties (`bool`, `i32`, `f32`,
  `string` up to 64 bytes) on every replicated entity; `set_state` writes them on the server,
  `state` reads them anywhere and `network.property_changed {entity_id, property, old, new}`
  announces changes on clients. `property_events: true` also reports pose properties.
- Other events: `network.authenticated`, `network.connected`, `network.disconnected`,
  `network.entity_spawned`, `network.entity_despawned`, `network.owner_changed`. Event-queue
  overflow in delta mode is counted (`counters.events_dropped`) instead of failing the tick.
- Lane payloads the engine does not interpret (prediction traffic on `Lane::INPUT`,
  `Lane::SESSION`, `Lane::DEFAULT`, application lanes 8..=15) are queued in a bounded inbox (256
  messages, 1 MiB) for `take_lane_payloads(world)`; `send_lane_payload` sends them.
  `Lane::REPLICATION`, `Lane::RPC` and `Lane::VOICE` are engine-owned.

### Lag compensation

Entities with `engine.NetworkHitboxes` have their world pose recorded into an
`engine_net_predict::ColliderHistory` after every server step (`history_ticks`).
`lag_compensated_raycast(world, &LagRaycast { shooter, view_tick, ray, layer_mask })` rewinds to the
tick the shooter claims to have seen, clamped by `LagCompensator` to `lag_rewind_ticks` and the
recorded history (future or non-finite claims are refused), skips the shooter's own entities (as
granted by `assign_owner`) and returns the entity ID, part, distance and point.
`lag_compensated_overlap_sphere` does the same for areas. A client reads `view_tick(world)` (the
server tick it is displaying minus `interpolation_delay_ticks`) and sends it in a "fire" RPC; the
`network.rpc` handler calls the raycast and applies damage itself. The claimed tick is
attacker-controlled; the clamp bounds how far back a hostile client can reach. The report's
`lag_comp` counts queries, clamped and rejected claims.

### Prediction

`engine_project::networking::predict` re-exports `engine-net-predict` (`PredictionClient`,
`InputSender`/`InputReceiver`, `PredictionLedger`/`KeyValidator`, `RollbackSession`, ...). Recipe:
create the sender and receiver natively, send their bytes with
`send_lane_payload(world, peer, Lane::INPUT.0, delivery, &bytes)` (the engine input command is a
different message kind and coexists), and feed the results of `take_lane_payloads` to the receiver
after checking `is_prediction_payload`. Reconcile against the replicated pose (`position`, `state`)
and the server tick in the report. There is no authored prediction marker: prediction is a
native-only API because it needs a game-specific deterministic simulation (see
[prediction](networking-prediction.md)).

### Voice

With `NetworkSettings::voice` set, the server creates a `VoiceRouter` (routing `global`, `channel`,
`proximity` or `channel_proximity` plus `max_distance`) and every `engine.NetworkVoice` entity owned
by a peer supplies that peer's authoritative position and channel. A speaker's `proximity_distance`
can only narrow the session distance. Clients call `send_voice_frame(world, &pcm,
end_of_talkspurt)` with one codec frame of 16-bit mono PCM (default raw PCM at 16 kHz and 20 ms,
320 samples; `VoiceSettings::codec` plugs in a real codec) and `pull_voice(world)` returns at most
one decoded or concealed frame per speaker from the jitter buffer, timed by the session's
simulation clock. Moderation: `set_voice_muted`, `set_voice_speaking_allowed` (server) and
`set_voice_channel` (client). Positions reach listeners only under proximity routing (see
[voice](networking-voice.md)). Capture, playback and spatial mixing belong to the audio domain.

### Telemetry

`NetworkStatus` (the `network` field of `RuntimeSnapshot` and of `project_run_headless`) adds
`mode`, `transport`, `security`, `conditions`, `peer_count`, `links[]` (per peer: `rtt_ms`,
sent/received bytes and packets, `lost_packets`, `dropped_unreliable`, congestion window, queued
bytes), `replication` (schema hash, tick, entities, per-peer `PeerTelemetry`: bytes per tick and in
total, compression ratio, relevant/sent/deferred entities, unacked packets, acked/lost packets,
oversize blocks, RPC received/rejected with reasons/refused/sent; on a client `ClientTelemetry`),
`counters` (RPC, malformed packets, dropped events, send errors, inbox drops, entity churn),
`voice` and `lag_comp`. Peers in `peers`, `links` and `replication.peers` are capped at
`max_reported_peers` (16 by default; `peer_count` and `peers_truncated` give the totals), so the
section stays far below the 64 KiB per-section bound `project_run_headless` enforces. Counters
contain no property values, keys or certificates.

### MCP

- `network_inspect` (read): `scene` summarizes the authored setup; `report` analyses a
  `project_run_headless` result, runtime snapshot or its `network` object (role, mode, transport,
  peers, link statistics, replication telemetry and findings such as packet loss, high RTT,
  backpressure or oversize blocks).
- `network_settings_set` (write): writes `engine.NetworkSession` (mode, link-simulation conditions,
  bandwidth, view radius, RPC rate, smoothing, lag-compensation window, voice defaults), overlaying
  existing fields and creating the carrying entity when needed.
- Every network component is editable with `component_set` and `component_remove` and
  schema-checked. No tool accepts keys, certificates or addresses.

### Verification

`cargo test -p engine-project --test network -- networking_delta::` runs runtimes over loopback QUIC (synthetic
rcgen identities) and TCP: authoritative movement, relevancy hiding a far entity, ownership-checked
input, an RPC round trip, convergence under 30 % loss with latency and jitter, state properties and
property events, lag-compensated raycasts against rewound poses, proximity voice routing with raw
PCM frames, lane payloads, telemetry bounds and schema rejection. The snapshot-mode suite
(`--test network -- networking::`) is unchanged. `cargo test -p engine-mcp --test networking` covers the tools.
