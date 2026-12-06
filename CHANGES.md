## Unreleased

## Release v0.1.1

- `Credentials` and `Account`: per-account key file with owner and mode
  checks; examples/testnet reads it instead of the environment.
- examples/probe and fixtures/probe: testnet answers to probes P1-P10, and a
  test decoding every captured frame.
- An order_state rejected that carries a cancel_reason (a crossing
  reject_post_only edit) is Canceled, not Rejected.
- Market orders send no time_in_force; market FOK is denied.

## Release v0.1.0

- Initial release: `Deribit` adapter (auth, heartbeat, cancel on disconnect,
  instruments with tick steps, sync via open orders and paged user trades,
  order entry, amend and cancel by id or label, raw book with gap resync,
  quotes and public trades), `Ws` websocket `Conn` and `connect`. Feature
  `suite`: `DeribitSim` and the conformance run. Example `testnet`.
