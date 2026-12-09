# Exact Files Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** Реализовать этап 1: точные копии любых файлов, сравнение двух папок и поиск эталона в коллекции.

**Architecture:** Отдельный модуль `exact` получает снимки файлов, исключает повторные пути и жёсткие ссылки, группирует по размеру, затем проверяет хеш и байты. Модуль `comparison` использует тот же движок для сопоставления по путям, содержимому и эталону. UI запускает задания в существующем фоновом потоке, CLI выдаёт JSON.

**Tech Stack:** Rust 2024, egui/eframe, BLAKE3, walkdir, same-file (уже есть в lockfile транзитивно).

**Spec:** ../../roadmap.md — этап 1.

## Global Constraints

- Существующие dHash-группы, CLI-команды и фильтры фото/видео сохраняются.
- Точный поиск всех расширений не декодирует содержимое файлов.
- Жёсткие ссылки отображаются отдельно и не считаются независимыми копиями.
- Сравнение папок и эталона доступно только для просмотра в этом этапе: операции очистки остаются у обычного поиска дубликатов.
- Изменение файла между инвентаризацией и чтением исключает его из результатов и добавляет предупреждение. Это проверка наблюдаемой метаинформации, не файловая транзакция.
- Папки сравниваются рекурсивно; ссылки не обходятся. Ошибки нельзя выдавать за несовпадение или отсутствие.

## Review Focus

1. Одинаковый размер и разные байты не дают ложного совпадения.
2. Пустые файлы и файлы без расширения включаются.
3. Вложенные/совпадающие корни и жёсткие ссылки не создают совпадение файла с самим собой.
4. Ошибка чтения или изменение после обхода даёт предупреждение, а не ложное равенство.
5. Эталон не попадает под удаление через UI.

## Task 1: exact engine

Files: create `src/exact.rs`; modify `src/engine.rs`, `src/video.rs`, `src/main.rs`, `Cargo.toml`, `Cargo.lock`.

Interfaces: `exact::scan(root, include, progress) -> Result<ScanResult, String>`; `exact::scan_paths(paths, progress) -> ScanResult`; result adds `hard_links`, `hashed` counters. `exact::snapshot(path) -> io::Result<FileRecord>` and `exact::equal_records(a, b) -> io::Result<bool>` are shared by comparison.

- [x] Add tests for arbitrary extensions, empty files, equal-size differences, unique-size hashing avoidance, deterministic ordering, hard links, removed/changed files during progress, invalid root and a chunk boundary comparison.
- [x] Run `cargo test --offline exact::tests`, observe missing feature failures.
- [x] Implement inventory, identity deduplication, size grouping, stable hashing and byte verification; delegate existing `engine::scan_exact`.
- [x] Run `cargo test --locked`, expect all tests passing.

## Task 2: folder comparison and reference matching

Files: create `src/comparison.rs`; modify `src/main.rs`.

Interfaces: `comparison::compare(left, right, mode, progress) -> Result<ComparisonResult, String>`; `comparison::find_reference(reference, collection, progress) -> Result<ComparisonResult, String>`; `ComparisonMode::{RelativePath, Content}`; result includes rows with statuses `identical`, `changed`, `left_only`, `right_only`, `same_file`, `error` and warnings.

- [x] Add tests for nested paths, missing sides, changed content, renamed copies, duplicates confined to one side, same/nested roots, file/folder reference and hard links to the reference.
- [x] Run tests against placeholder implementations, expect behavioral failures.
- [x] Implement read-only reports with snapshot validation and cross-side matching, excluding self-matches.
- [x] Run the complete suite, expect all passing.

## Task 3: GUI, CLI and documentation

Files: modify `src/main.rs`, `README.md`, `docs/roadmap.md`; create CLI integration tests if needed.

- [x] Test argument parsing for all-files scan, folder compare and reference search, missing values, contradictory flags and paths with spaces.
- [x] Observe parser failures, implement typed commands and dispatch.
- [x] GUI: all-files filter, task selector, second root/reference picker, comparison mode, background execution, read-only comparison rows and hard-link information. Generic file cards show properties without image decoding errors. Retain normal image/video workflows.
- [x] Guard exact cleanup with byte revalidation before destructive actions.
- [x] Run `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`, `cargo build --locked --release`; run CLI smoke fixtures and inspect GUI where available.
- [x] Update README and roadmap with implemented capabilities and limitations; obtain independent code review and resolve important findings.

## Execution notes

- Baseline: 15 tests pass.
- Managed worktree creation failed because the Git owner differs from the current Windows account. Work proceeds on a separate `codex/exact-files` branch in the original checkout without changing global Git trust settings.
- No commits, pushes or merges are required to make the change reviewable; leave the working diff for the user.

## Итог реализации

Реализованы точные копии любых файлов, фильтры фото/видео, сравнение папок по путям и содержимому, поиск эталона. Отчёты сравнения доступны только для просмотра. Независимый обзор выявил четыре важных замечания; исправлены обработка неполного сравнения, исключение всей эталонной коллекции, повторная проверка ранних результатов и квадратичная проверка участников группы. Поведенческие исправления закреплены регрессионными тестами.

Уточнение реализации: состояние файлов проверяется по наблюдаемой метаинформации, без транзакционного снимка. При ошибках поиска содержимого неопределённые несовпавшие строки помечаются как ошибки; абсолютное отсутствие совпадения не утверждается. Результат содержит все пары совпадающих путей между сторонами, поэтому множество копий одного файла с обеих сторон может дать большой отчёт.
