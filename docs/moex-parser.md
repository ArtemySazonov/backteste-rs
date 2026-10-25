# MOEX CSV Event Source

`backteste-rs-moex` reads the ten-column equity/currency order-log CSV defined in [moex-format.md](moex-format.md). It streams one record per `EventSource::next_event` call. It does not collect the input file or reconcile paired trades.

Use `MoexEventSource::from_path(path)` for a file or `MoexEventSource::from_reader(reader)` for any `Read` implementation. Both constructors validate the exact header. Parse errors include the physical source line. Feed errors convert into the core crate's `FeedError`.

The adapter accepts nine-digit millisecond and twelve-digit microsecond `TIME` values. It validates clock ranges, integer identifiers and quantities, positive volume, action values, exact decimal fields, and trade-only optional fields. Trade rows require both `TRADENO` and `TRADEPRICE`; other actions require both fields to be empty. Empty trailing CSV fields and CRLF line endings are supported.

`EventSeq` starts at one and counts physical data records. It does not use `NO`, which remains unsupported as a public event field by the core API. The source `NO` value is validated as an unsigned integer but is not retained. The core owns trade-pair reconciliation, pending-pair limits, and book mutation. The adapter makes no claim that a full exchange file is valid.

Run focused tests with `cargo test -p backteste-rs-moex` from the workspace root.

Python callers can fetch current instrument metadata separately with
`IssInstrumentMetadata.fetch(engine, market, board, security)`. This explicit
request is not part of CSV parsing or replay. See [moex-format.md](moex-format.md)
for metadata fields and historical-use limits.