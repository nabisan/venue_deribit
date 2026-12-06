# Fixtures from testnet

- STATUS: CLOSED
- PRIORITY: 60

Capture real frames for every decoded message type and replay them through
the decoders in a test, so DeribitSim's shapes are checked against the venue.

examples/probe writes fixtures/probe/Pn.txt; wire::fixtures decodes every
venue frame in them.
