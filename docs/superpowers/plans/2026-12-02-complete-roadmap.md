# Complete Roadmap Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development for isolated backend tasks and superpowers:executing-plans for integration. Do not overwrite other workers' files or make commits/pushes.

**Goal:** Реализовать оставшиеся этапы 3–8 согласованной дорожной карты без дополнительных согласований.
**Architecture:** Rust остаётся самостоятельным приложением для точных копий и базовых изображений. Асинхронные превью, сохранение настроек, SQLite-кеш и общий анализатор признаков интегрируются в GUI/CLI. Расширенные декодеры и локальные ML-модели подключаются через ограниченный дочерний Python-обработчик с локальным окружением, явной диагностикой зависимостей и версионированными признаками.
**Tech Stack:** Rust/egui, serde, SQLite, BLAKE3; optional local Python 3.12, FFmpeg and format libraries; optional local ONNX encoders.
**Spec:** ../../roadmap.md, stages 3–8. User explicitly authorized autonomous completion.

## Global Constraints

- Preserve current exact-copy semantics, protected-folder guards, cancellation and dHash corpus compatibility.
- No incomplete/unsupported/empty representation is accepted as an equality result. Advanced representation reports are read-only; semantic matches are never duplicate-cleanup candidates.
- No network access during analysis; optional dependency/model setup is an explicit separate command. All subprocesses run under the existing timeout/tree/output controls.
- Cache key includes canonical path, physical identity, size, modification time, algorithm version and representation parameters. Cache loss/corruption never prevents uncached analysis or authorizes deletion.
- Optional helper features use JSON `Feature { key: string|null, representation: string, data: object, description: string }`. `data.kind` identifies canonical, tokens, sequence, audio, embedding or geometry. Keep feature JSON below 1 MiB. Cache only after validating the input snapshot again.
- Helper extracts one path per invocation. No user scripts/macros, model downloads, extraction outside temporary directories, archive links, path traversal, encrypted archives or unbounded recursion.
- Update actual capability documentation; format families in the roadmap do not imply every codec variant works.

## Review Focus

1. Stale preview results after navigation; bounded queues and decoded/texture memory.
2. Replaced files, hard links and stale/corrupt cache entries; exact cleanup still compares bytes.
3. False audio/image/fragment matches on silence, uniform scenes and insufficient overlap.
4. Unsupported/encrypted documents and archives, decompression limits, local-only model inference.
5. All GUI/CLI options produce the same method and thresholds; settings never silently discard protected paths.

## Task 1: UI result management and cache (stages 3–4)

Files: `src/preview.rs`, `src/settings.rs`, `src/cache.rs`, `src/results.rs`, existing main/job/engine/exact/video/cli.

- [ ] Tests first: stale generation, bounded pending work, recommendation tie-break, hard-link space accounting, settings round-trip/corruption and cache invalidation/version/corruption.
- [ ] Bounded background preview workers, generation checking, limited RGBA and texture caches. UI does no image decoding.
- [ ] Metadata/sorting, criteria for preferred copy, select-rest, match explanation, conservative releasable bytes, CSV/JSON exports.
- [ ] Atomic settings persistence and last-folder restoration. SQLite feature/hash cache, force refresh and clear controls, bounded rows/size; cache hits visible.
- [ ] Accelerate legacy dHash matching using exact Hamming index while proving equivalence against existing greedy grouping.

## Task 2: document/archive/specialized representations (stages 7–8)

Files owned by worker: `helpers/representations.py`, `helpers/test_representations.py`, `helpers/README.md`.

- [ ] Native Python extraction with tests for text/structured text, office values/formulas/structure/style, presentations, books, subtitles, playlists, archives and compressed streams.
- [ ] Specialized extraction with tests for MIDI/MusicXML, email, fonts, 3D geometry/materials, geodata, consistent read-only SQLite snapshots, supported disk-image filesystems.
- [ ] Method names and feature schema documented in helper README; missing optional libraries/tools produce errors, not placeholder features.
- [ ] Rendering via optional local PyMuPDF/office tools where supported; record page order and representation.

## Task 3: media representations (stages 5–6)

Files owned by worker: `helpers/media.py`, `helpers/test_media.py`, `helpers/media-methods.md`.

- [ ] Expand image extensions and actual decoders, orientation/pixel content, rotations/reflections, animations, crops/watermarks.
- [ ] Audio PCM and fingerprints, gain/silence/offset robustness, metadata/cover support; video temporal sequence and audio track, fragment time intervals.
- [ ] Tests with positive and negative/generated fixtures, silence/constant-scene rejection, shifted/truncated/reencoded samples, dependency errors and cancellation via parent process containment.

## Task 4: optional runtime and semantic encoders (stage 8)

Files: `tools/setup-content.ps1`, `helpers/semantic.py`, helper requirements and tests, `src/helper.rs`.

- [ ] Project-local runtime setup with pinned/tested dependencies and provenance; no global installation. Existing Python can be selected explicitly.
- [ ] Local ONNX image/audio encoders; separate semantic method/cosine similarity, model shape validation, no automatic download in scan; setup command for reviewed model sources.
- [ ] Helper launch resolves adjacent helper/runtime or explicit environment settings; capabilities report identifies missing decoders/models accurately.

## Task 5: common analysis, integration and validation

Files: `src/content.rs`, main/cli/results/export/docs.

- [ ] Method catalog, controlled feature extraction, caching and per-family matching with evidence and time offsets. Semantic results remain read-only.
- [ ] Advanced GUI/CLI methods, capability checks, parameters and exports; render details in file cards including audio playback via system player.
- [ ] Cross-family fixtures, large-collection warm/cold measurements, independent reviews, fmt/clippy/full tests/release build, GUI smoke.
- [ ] Mark roadmap items complete only with actual working handler/tests; document unsupported format variants and unavailable external tools.

## Execution state

Baseline: stages 1–2, 56 tests passing; branch `codex/exact-files`, all changes uncommitted. Preserve prior work. Working ledger: `target/complete-roadmap/progress.md`. Parent owns Rust/Cargo/UI integration; only one implementation worker at a time owns disjoint helper files. Reviews are read-only. No merges, pushes, publishing or messages to third parties.


## Итог исполнения

Задачи 1–4 и интеграция задачи 5 реализованы с ограничениями из docs/advanced.md. Проверки: Rust 63+2, Python 42, fmt, Clippy, release, CLI и GUI smoke пройдены. Приёмка всего исходного объёма ещё не полная: независимое ревью было недоступно из-за лимита сервиса, исчерпывающая калибровка вариантов форматов и измерение пика памяти не выполнены. DOC/PPT и Office-рендер на Windows остаются условными возможностями. Не считать все пункты исходной дорожной карты закрытыми.
