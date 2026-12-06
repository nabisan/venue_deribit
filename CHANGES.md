## Unreleased

- `Credentials` and `Account`: per-account key file with owner and mode
  checks; examples/testnet reads it instead of the environment.

## Release v0.1.0

- Initial release: `Deribit` adapter (auth, heartbeat, cancel on disconnect,
  instruments with tick steps, sync via open orders and paged user trades,
  order entry, amend and cancel by id or label, raw book with gap resync,
  quotes and public trades), `Ws` websocket `Conn` and `connect`. Feature
  `suite`: `DeribitSim` and the conformance run. Example `testnet`.
