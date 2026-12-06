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

examples/probe results 2026-12-06 (fixtures/probe):
P1 cancel or edit of a cancelled or filled order: 11044 not_open_order.
P2 unfilled IOC and FOK: reply order_state cancelled, no cancel_reason.
   Crossing reject_post_only edit: reply order_state rejected with
   cancel_reason edit_post_only_reject (fixed: now Canceled).
P3 a taker fill arrives user.trades, user.orders(filled), then the reply.
P5 errors only, no order_state rejected: reduce_only 11030, below
   contract size -32602, price band 10007, off tick -32602.
P6 market with time_in_force immediate_or_cancel: -32602 (fixed: market
   sends none). Market with no tif or with good_til_cancelled fills.
P7 fee arrives in exponent form (2.2e-7); decodes.
P8 inconclusive: the account has no trades older than a day.
P9 cancel_by_label returns a count; detailed=true returns
   [{type, result:[orders]}]; unknown label returns 0.
P10 limits: matching_engine lanes, non_matching_engine 20/s burst 100.
P4 get_order_state 33 min after close: the cancelled order returns 10004
   order_not_found; filled orders still return order_state filled. A
   not-found after a cancel is ambiguous, so a per-order query (venue task
   280005) can settle fills late but never proves a cancel.
Open: P8 (needs an account with trades older than a day).
