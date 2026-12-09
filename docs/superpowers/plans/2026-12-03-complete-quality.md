# Complete application quality plan

User explicitly authorized all five proposed improvements and autonomous execution. Build on current Rust/egui/Python architecture; preserve exact byte validation and read-only advanced reports. No publish/commit or global installs.

## Design

Use categories and result filters in existing UI, explain representation and intervals. Reuse local ONNX sessions across bounded batches; index semantic candidates with a mathematically complete range search or exact pruning (no approximate recall loss). Temporal candidate pruning may reject pairs only when existing overlap/duration rules prove impossibility. Legacy DOC/PPT extraction should parse bounded structures locally, reject encryption/active content, preserve no-network rules; do not silently enable unsandboxed Office. Portable build script stages explicit dependency files and provenance, produces checksums and basic/full ZIPs.

## Tasks

- [x] Parent: category catalog, result filters, clear explanations; accelerated feature extraction and candidate comparison with cancellation preserved. Test against exhaustive comparison, cold/warm benchmark.
- [x] Legacy formats worker: safe Windows DOC/PPT text extraction with positive/negative fixtures; document precise supported variants. Own helpers/legacy_office.py, helpers/test_legacy_office.py, minimal representations dispatch only.
- [x] Media QA worker: real codec/video positives/negatives, offsets, corruption and robustness; fix demonstrated defects only. Own helpers/media.py, helpers/test_media.py, helpers/media-methods.md.
- [x] Packaging worker: portable basic/full packaging with runtime/models/tools discovery, manifest/provenance, checksums and local smoke. Own tools/package.ps1, docs/distribution.md. Never copy private state, credentials or scan data.
- [x] Review each changed area, integrate, fmt/Clippy/Rust+Python tests/release, benchmarks, actual basic/full artifacts and CLI smoke. Update actual format matrix and remaining limitations; no universal codec or 100x claims.

Review focus: process cancellation with batched work, cache invalidation, no stale source changes, exact candidate completeness, legacy bounds, distribution dependency licenses and test data exclusion.


## Final execution evidence — 2026-12-03

Implemented all five scoped directions. Rust: 72 unit + 3 integration tests passed, fmt/Clippy clean, locked release built. Python: 74 tests passed, including 20 legacy and 16 media tests. Independent scoped reviews completed for media, legacy, packaging, indices/batches/filter UI and accessibility delta. Media network-isolation test was hardened after review; DOC contract explicitly includes style-hidden literal main-story text.

Performance evidence: semantic-benchmark.json, 8 images; 8 separate model processes 8.672s, one shared-model batch 1.545s (5.61x), identical vectors. CLI cold1.843s/warm0.229s, same28pairs. Hamming dedup preserves10000owners inone node; metricrecall tests match exhaustive cosine. Temporalindex uses allhashes (necessary at-least-one close frame property); >250000hashes fallback exhaustive. Existing per-process timeout applies to batch too.

Actual media matcher CLI 8cases passed (MP3/gain positives; changed/reordered audio negatives; audiofragment; video reencode/fragment; other video negative). Final release DOC/PPT duplicate pairs passed. GUI headless WindowsUIA smoke passed categories, sourcepath, expected pair, native SetValue resultfilter, filteredempty, reset, disableddelete. AccessKit enabled because previous app exposed only titlebar; stable labelled controls and targeted text SetValue added withunit regression.

Final portable Basic 4,973,161bytes / 8files, Full407,528,408bytes /3783files. Relocated help/exact scans/Full Pythonimports,capabilities,advancedtext,FFmpeg checks passed. All final manifest members and archive sidecars rehashed; executable hash matches currentrelease. Detailed hashes: target/complete-roadmap/final-package-verification.json.

Limits retained: DOC Word97 subset and PPT literaltext, not universalOffice render; codec support dependsdecoders; literalstylehiddenDOCtextincluded; MLsharedwithin8filebatches (not daemon); worstcasequadratic exactsearch andboundedfallback; licenses/provenance materials partialforpublicdistribution asdocumented. No commits/push/publication/globalinstalls. Previous uncommittedworkpreserved.
