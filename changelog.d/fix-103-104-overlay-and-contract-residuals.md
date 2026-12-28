### Fixed
- the in-memory overlay enforces per-file, total-byte and entry-count limits and reports a clean disk-full or insufficient-resources error instead of allocating without bound
- overwrite truncates to zero and reports a bounded, saturating allocation hint instead of the always-zero hint
- file allocation sizes round up without overflowing near `u64::MAX`
- sidecar replacement preserves the destination DACL on Windows and uses unpredictable temporary filenames
- `get_security` returns the effective descriptor and `set_security` reports `STATUS_NOT_SUPPORTED` rather than false success
- overlay write, resize, overwrite and rename read-modify-write paths are serialised
