# Application quality implementation plan

Execution: executing-plans, inline. User authorized autonomous improvements and approved starting with export safety.

Goal: prevent data loss, preserve useful comparison evidence, improve result clarity without changing duplicate semantics.
Architecture: one export boundary shared by GUI/CLI, exclusive creation and protection policy. Extend existing report schema; preserve all earlier work.

- [x] Add failing regression tests for existing output, hard-link alias, protected destination and successful new output.
- [x] Implement exclusive output creation and pass protection policy from GUI/CLI. No overwrite option.
- [x] Preserve numeric differences and fragment offsets in CSV; include skipped errors. Add regression test.
- [x] Clarify advanced mode labels and space estimate semantics; document export behavior.
- [x] Run fmt, Clippy, Rust/Python tests, release build and CLI smoke with original bytes unchanged.

Further performance/UI changes require observed issues and separate measurements. Do not claim 100x speedup.

## Verification and remaining scope

Final: 66 Rust unit tests + 3 CLI integration tests, 42 Python tests, fmt, Clippy and release build passed. Release smoke confirmed source preservation, rejection of protected output, successful 10-column CSV and existing-report preservation. Fresh limited review by review_quality found no functional bugs in export/CSV/filter changes; its Clippy remark was fixed.

UI changes: searchable method catalog, dependency/extension disclosure, reset tolerance to 5 on method change, clearer delete-space label. These controls compile but were not visually retested this pass. agent-desktop status reports state_root_privacy.ok=false for C:/Users/w1cked/.agent-desktop; no permissions changed.

Broader work remains on the original roadmap: Windows legacy Office handlers, codec calibration, pairwise semantic/temporal search scaling, model-process reuse, peak-memory measurements. This increment does not claim 100x improvement or full roadmap acceptance. Earlier uncommitted work preserved; no commit or publish.
