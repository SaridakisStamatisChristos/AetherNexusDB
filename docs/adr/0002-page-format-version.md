# ADR 0002: The page magic is the format version

Status: accepted (2026-12-18)

Every page begins with the 4-byte magic `NX01`. The magic doubles as the on-disk format
version: `NX` identifies the project, `01` the layout (header fields, payload limit, CRC-32
over all bytes but the trailer, zero padding).

Decision: `decode` accepts only `NX01`. Any other magic, including future versions, is
`Corrupt`, even when the checksum is valid (tested in
`crates/storage/tests/page_codec.rs::unknown_format_versions_are_rejected`). A format change
must introduce a new magic (`NX02`, ...), a decoder for it, and an explicit migration or
dual-read path with its own tests; it must never reinterpret `NX01` pages.

Consequences: old binaries fail closed on newer files instead of misreading them. There is
no in-place upgrade yet; Campaign T4 (upgrade tests) owns that work.
