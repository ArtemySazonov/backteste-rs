# Operating a replay

1. Confirm the [input format](moex-format.md), instrument IDs, scales and session dates. Keep source archives unchanged.
2. Select a positive live-order bound and distinct pending and completed trade limits. Choose a new output directory on a filesystem with space for the staged tables.
3. Build a fresh engine and pass all days for one continuous study in a single archive call. Each day starts with empty books. Cash, positions and strategy state carry forward.
4. Reconcile the selected and skipped record counts, fills, fees, rejections and final equity with `summary.json`. Inspect the orders dataset for unsuccessful requests.

| Symptom | Check |
| --- | --- |
| Missing day or duplicate date | Each ZIP member needs a unique supported date and a safe relative name. See [archive rules](moex-parser.md). |
| Unknown order or overfill | Inspect the instrument, side, order ID, preceding adds and remaining volume. Preserve the failing source and do not synthesize missing volume. |
| Unmatched or invalid trade pair | Check both action-2 records and surrounding file order before retrying. |
| No matching instruments | Verify configured spelling and the symbols in the archive. |
| Rejected request | Check cash including fees, the full sale quantity and the position limit. See [execution](execution.md). |
| ISS validation failure | Check board, security, column names and the validity of the returned terms. Replay does not require network access. |
| Failed output publication | Check the destination, available space, permissions and callback schema. Restart with a fresh engine and destination. |

The archive writer publishes completed output after validation. If a process is killed, a hidden staging directory can remain. Confirm the owner and that no run is active before managing any abandoned output.

A ZIP replay validates only configured books. An order log may lack a complete opening snapshot. A successful synthetic test makes no claim about the completeness of a full market dataset. Use [benchmarks](../benchmarks/README.md) to plan memory and throughput for your own workload.
