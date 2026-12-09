# Portable Windows builds

From the project root, after `cargo build --release`, run PowerShell 7:

```powershell
pwsh -NoProfile -File tools/package.ps1
pwsh -NoProfile -File tools/package.ps1 -Edition Full -WithModels
```

Outputs are `target/dist/duplicate-finder-<version>-win-x64-basic.zip` and
`...-full.zip`, each with a `.zip.sha256` sidecar. Extract the entire ZIP into a
writable folder, then launch `duplicate-finder.exe`. Do not launch inside the ZIP.
The app can still use its normal user settings/cache; `--no-cache` disables scan
cache use. Packaging smoke checks use temporary fixtures and `--no-cache`.

Basic contains the native executable and documentation: exact file comparison,
native image similarity and native operations need no Python installation. Full
adds the project-local embedded Python runtime and installed dependency files,
explicit production helpers, and FFmpeg/FFprobe. It discovers media tools next to
the input executable first, then on PATH; both are required for Full. No global
installation, dependency download or model download happens during packaging.
Prepare missing local dependencies separately with `tools/setup-content.ps1`.

Models are excluded by default. `-WithModels` adds both existing ONNX models only
after comparing their SHA256 to the pinned setup checksums. Semantic image/audio
methods require these models; Full without them still supports other methods.
Unavailable codecs and unsupported document variants remain unavailable; see the
advanced documentation and the app's capability report.

The script uses fixed helper/document names and installed Python distribution
RECORD entries as its allowlist. It excludes Python bytecode and directories named
`test`, `tests` or `SelfTest` (case insensitive),
installer-only pip/wheel, local downloads, source tests and user scan/state files.
No whole workspace or runtime directory is copied. Runtime distribution metadata
and recorded license files travel with the corresponding dependencies.

Every ZIP contains `manifest.json` with application version, executable and file
SHA256 values, Python package versions, FFmpeg build identification and optional
model revisions/checksums. `Cargo.lock` records Rust dependency versions. ZIP
sidecars checksum the final archive; timestamps mean repeated archives need not
have identical checksums. The manifest excludes its own checksum by definition.

The script extracts each archive to a fresh temporary path and checks relocated
CLI help and exact duplicate grouping; Full also checks Python imports, CLI
capabilities, advanced text analysis and both media tools with system-only PATH.
`-SkipSmoke` is available for packaging-only workflows and skips these
checks. `-Executable PATH` selects a previously built executable. Staging uses a
unique directory under `target/dist`; failed staging remains for diagnosis.

## License/provenance limits

`THIRD-PARTY-NOTICES.txt` explicitly describes incomplete coverage. Available
Python and FFmpeg license materials are collected, but Rust transitive license
texts, model cards/licenses, bundled native wheel libraries and FFmpeg source/build
obligations have not been exhaustively audited. These local portable artifacts
are not a claim that public redistribution obligations are complete. Review the
actual chosen binaries and all upstream obligations before publishing them.
