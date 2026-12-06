# Testnet probes

- STATUS: OPEN
- PRIORITY: 80

Run examples/testnet and the probe list from the design page against
test.deribit.com: auth scope, heartbeat test_request, cancel on disconnect,
post_only reject 11054, edit_post_only_reject, label reuse 13032, cancel by
label before ack, trade paging with has_more, book change_id gap, option
tick steps. Record what differs from the docs.

examples/testnet passed on test.deribit.com 2026-12-06: login, sync,
quote, post-only submit, amend in place by order_id, cancel, clean exit.
