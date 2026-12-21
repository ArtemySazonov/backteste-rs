# MOEX input and archive limits

`MoexEventSource::from_reader` accepts a Rust reader and `from_path` opens plain files. The parser accepts the [type A header](moex-format.md), UTF-8 text, LF or CRLF and one complete CSV record per physical line. It validates all fields before symbol selection, skips blank lines and reports physical line numbers. `EventSeq` counts data records from one independently of NO. A parse failure permanently stops that source.

`discover` takes ZIPs and/or plain daily files. It sorts by calendar date parsed from OrderLogYYYYMMDD with an optional .txt or .csv extension. A date represents one complete session. Duplicate dates, invalid dates and empty archives fail. ZIP files may contain safe subdirectories. Keep unrelated files out of the archive.

Stored and deflated ZIP and ZIP64 members are read directly. Encrypted entries, links, unsafe names, duplicated names, inconsistent headers, corrupt CRCs and declared size mismatches fail. Limits are 4,096 entries and 16 MiB of central directory per ZIP, 128 GiB of uncompressed data per log and 64 KiB per physical record. Validation requires reaching EOF. No source path is opened for writing.

Archive replay validates book state for configured symbols only. The output summary records selected and skipped counts per file. Unknown symbols are still subject to CSV field validation. A run with zero matching records fails. Historical completeness and cross-session continuity of source orders are never assumed.
