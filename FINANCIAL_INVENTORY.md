# Read-only financial inventory

`GetFinancialInventory` requires `inventory:read`. The CLI command
`get-financial-inventory` sends the default request. The
[protobuf definitions](ldk-server-grpc/src/proto/api.proto) also support
incremental reads.

## Interpreting a snapshot

Check the schema, `atomic`, `gaps`, chain tips and sync times together.

- Schema 2 with `atomic = true` captures the wallet, channels, monitors,
  sweeper and payment store together. The node checks the durable payment
  revision while it holds the component locks. A stopped node or an incomplete
  payment history can still produce gaps in an atomic response.
- Schema 1 with `atomic = false` provides diagnostic evidence. Contention or
  a changed payment revision can return this fallback with
  `accounting_snapshot_contended`. Retry before reconciling balances.

Check for stale syncs and divergent chain tips even when `gaps` is empty.
Treat an unavailable RPC, an unknown amount or incomplete history as missing
evidence. Substituting zero can hide a discrepancy.

A channel's `accounting_balance_msat` is the holder allocation before fees.
Outbound HTLCs remain in that allocation until resolved. Inbound HTLCs are
conditional. Funding outputs include peer funds. Monitor claims can describe
alternative commitments and tracked sweeps can overlap wallet outputs.
Adding these fields together would double count funds.

## Reading payment history

An empty request asks for the durable history. The current node bounds this
read to 10,000 payments and five seconds. A failed read reports
`payment_history_snapshot_unavailable` and may include cached payments.

For an incremental read, set `payment_delta` and supply a positive
`page_budget`. Send the last accepted `head` as `since`. Include outstanding
IDs in `reread` to refresh payments whose status may have changed.
Set `backfill` to fetch older pages and pass `next_backfill` back as
`backfill_token` until the response omits it. Deduplicate by payment ID.

Only advance the cursor after validating and applying the response. A
missing delta, `payment_history_delta_unavailable` or a missing requested ID
requires reconciliation. If `since_found` is false, rebuild the history.
The projected payment records omit preimages, invoices and payer notes.
