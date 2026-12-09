[CmdletBinding()]
param(
    [ValidateSet('Basic','Full','Both')][string]$Edition = 'Both',
    [switch]$WithModels,
    [string]$Executable,
    [switch]$SkipSmoke
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
if (-not $Executable) { $Executable = Join-Path $root 'target/release/duplicate-finder.exe' }
$Executable = (Resolve-Path -LiteralPath $Executable).Path
$output = Join-Path $root 'target/dist'
New-Item -ItemType Directory -Force -Path $output | Out-Null
$version = [regex]::Match((Get-Content (Join-Path $root 'Cargo.toml') -Raw), '(?m)^version = "([^"]+)"').Groups[1].Value
$run = Join-Path $output ('build-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $run | Out-Null
function Copy-Allowed([string]$Source, [string]$Relative, [string]$Stage) {
    if (-not (Test-Path -LiteralPath $Source -PathType Leaf)) { throw "Required package file missing: $Source" }
    if ((Get-Item -LiteralPath $Source).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Refusing linked file: $Source" }
    $destination = Join-Path $Stage $Relative
    New-Item -ItemType Directory -Force -Path (Split-Path $destination) | Out-Null
    Copy-Item -LiteralPath $Source -Destination $destination
}
function Invoke-Smoke([string]$Program, [string[]]$Arguments) {
    # Windows GUI-subsystem executables are not synchronously awaited by every
    # PowerShell native invocation shape. Explicit process ownership is required.
    $start = [Diagnostics.ProcessStartInfo]::new($Program)
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    foreach ($variable in @('DUPLICATE_FINDER_HELPERS','DUPLICATE_FINDER_PYTHON','DUPLICATE_FINDER_MODELS','DUPLICATE_FINDER_FFMPEG','DUPLICATE_FINDER_FFPROBE')) {
        $start.Environment.Remove($variable) | Out-Null
    }
    foreach ($argument in $Arguments) { $start.ArgumentList.Add($argument) }
    $process = [Diagnostics.Process]::Start($start)
    try {
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        if (-not $process.WaitForExit(180000)) { $process.Kill($true); throw "Smoke command timed out: $Program" }
        $result = $stdout.GetAwaiter().GetResult()
        $errorText = $stderr.GetAwaiter().GetResult()
        if ($process.ExitCode -ne 0) { throw "Smoke command failed ($($process.ExitCode)): $Program $errorText" }
        return $result
    } finally { $process.Dispose() }
}
$editions = if ($Edition -eq 'Both') { @('Basic','Full') } else { @($Edition) }
foreach ($kind in $editions) {
    $name = "duplicate-finder-$version-win-x64-$($kind.ToLowerInvariant())"
    $stage = Join-Path $run $name
    New-Item -ItemType Directory -Path $stage | Out-Null
    Copy-Allowed $Executable 'duplicate-finder.exe' $stage
    foreach ($file in @('README.md','docs/advanced.md','docs/image-compatibility.md','docs/distribution.md','Cargo.lock')) {
        Copy-Allowed (Join-Path $root $file) $file $stage
    }
    $components = @()
    $models = @()
    if ($kind -eq 'Full') {
        foreach ($file in @('runner.py','representations.py','semantic.py','media.py','legacy_office.py','methods.json','README.md','requirements.txt','requirements.lock','media-methods.md')) {
            $source = Join-Path $root "helpers/$file"
            if (Test-Path -LiteralPath $source) { Copy-Allowed $source "helpers/$file" $stage }
            elseif ($file -notin @('legacy_office.py','media-methods.md')) { throw "Missing helper: $file" }
        }
        $python = Join-Path $root 'tools/python/python.exe'
        if (-not (Test-Path -LiteralPath $python)) { throw 'Full packaging requires tools/python/python.exe; run setup-content.ps1 first.' }
        # Installed distribution RECORDs form the file allowlist. Never copy the runtime tree wholesale.
        $inventoryCode = @'
import importlib.metadata as m,json,pathlib,sys
site=pathlib.Path(sys.executable).parent/'Lib/site-packages'
items=[]; files=set()
for d in m.distributions(path=[str(site)]):
    name=d.metadata['Name']
    if name.lower() in ('pip','wheel'): continue
    if d.files is None: raise RuntimeError('Missing RECORD: '+name)
    items.append({'name':name,'version':d.version,'license':d.metadata.get('License-Expression') or d.metadata.get('License','Unspecified')})
    for f in d.files:
        p=pathlib.Path(d.locate_file(f)).resolve()
        try: rel=p.relative_to(site.resolve())
        except ValueError: continue
        if p.is_file() and not any(x.lower() in ('__pycache__','tests','test','selftest') for x in rel.parts) and p.suffix not in ('.pyc','.pyo'):
            files.add(rel.as_posix())
print(json.dumps({'components':items,'files':sorted(files)}))
'@
        $raw = & $python -B -c $inventoryCode
        if ($LASTEXITCODE -ne 0) { throw 'Python dependency inventory failed' }
        $inventory = $raw | ConvertFrom-Json
        $components += $inventory.components
        foreach ($file in $inventory.files) {
            Copy-Allowed (Join-Path $root "tools/python/Lib/site-packages/$file") "tools/python/Lib/site-packages/$file" $stage
        }
        foreach ($file in Get-ChildItem (Split-Path $python) -File) {
            if ($file.Name -match '^(python(3|312)?\.(exe|dll|zip)|python312\._pth|LICENSE\.txt|[a-zA-Z0-9_\-]+\.(pyd|dll))$') {
                Copy-Allowed $file.FullName "tools/python/$($file.Name)" $stage
            }
        }
        @('python312.zip','.','Lib/site-packages','../../helpers','import site') | Set-Content (Join-Path $stage 'tools/python/python312._pth') -Encoding ascii
        $components += @{ name='Python'; version=(& $python -B --version); source='https://www.python.org/ftp/python/3.12.10/python-3.12.10-embed-amd64.zip' }
        foreach ($tool in @('ffmpeg','ffprobe')) {
            $local = Join-Path (Split-Path $Executable) "$tool.exe"
            if (Test-Path -LiteralPath $local) { $source = $local }
            else { $command = Get-Command "$tool.exe" -ErrorAction SilentlyContinue; $source = if ($command) { $command.Source } else { $null } }
            if (-not $source) { throw "Full packaging requires $tool next to the executable or on PATH" }
            Copy-Allowed $source "$tool.exe" $stage
            $toolVersion = & $source -version 2>&1 | Select-Object -First 1
            $components += @{ name=$tool; version=[string]$toolVersion; sha256=(Get-FileHash $source -Algorithm SHA256).Hash.ToLowerInvariant(); source='Local installed binary; build configuration available via -version; upstream https://ffmpeg.org/' }
            foreach ($notice in @('LICENSE','LICENSE.txt','COPYING','README.txt')) {
                $noticePath = Join-Path (Split-Path (Split-Path $source)) $notice
                if (Test-Path -LiteralPath $noticePath -PathType Leaf) { Copy-Allowed $noticePath "notices/$tool/$notice" $stage }
            }
        }
        if ($WithModels) {
            foreach ($model in @(
                @{name='image'; hash='583fd1110a514667812fee7d684952aaf82a99b959760c8d7dca7e0ab9839299'; source='https://huggingface.co/Xenova/clip-vit-base-patch32/tree/6b7c523703ae26e39be4b03774966f8571c7f523'},
                @{name='audio'; hash='3fcff2c8824e7bcb83a983f2a49edab3b60cbcf4872ac70efee517355173bd1f'; source='https://huggingface.co/Xenova/clap-htsat-unfused/tree/c28f2883575e590e04d3146ff0713c2448d691ba'}
            )) {
                $source = Join-Path $root "models/$($model.name).onnx"
                if ((Get-FileHash $source -Algorithm SHA256).Hash.ToLowerInvariant() -ne $model.hash) { throw "Model checksum mismatch: $($model.name)" }
                Copy-Allowed $source "models/$($model.name).onnx" $stage
                $models += $model
            }
        }
    }
    @'
THIRD-PARTY MATERIALS AND PROVENANCE
This package collects Python distribution metadata/licenses from installed RECORD files,
Python LICENSE.txt, available FFmpeg notices, Cargo.lock and model upstream revisions.
Coverage is incomplete: Rust transitive license texts, model license/model cards, native
wheel bundled-library notices and FFmpeg corresponding source/build materials have NOT
been exhaustively audited. This is a local portable build, not a claim of redistribution
license compliance. Review upstream obligations before publishing or sharing it.
No dependency or model is downloaded by package.ps1.
'@ | Set-Content (Join-Path $stage 'THIRD-PARTY-NOTICES.txt') -Encoding utf8
    $manifest = [ordered]@{ format=1; application='duplicate-finder'; version=$version; edition=$kind; platform='windows-x64'; createdUtc=[DateTime]::UtcNow.ToString('o'); executableSha256=(Get-FileHash $Executable -Algorithm SHA256).Hash.ToLowerInvariant(); components=$components; models=$models; licenseCoverage='partial; see THIRD-PARTY-NOTICES.txt'; files=@() }
    $manifest.files = @(Get-ChildItem $stage -Recurse -File | Sort-Object FullName | ForEach-Object {
        @{path=[IO.Path]::GetRelativePath($stage,$_.FullName).Replace('\','/'); bytes=$_.Length; sha256=(Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()}
    })
    $manifest | ConvertTo-Json -Depth 12 | Set-Content (Join-Path $stage 'manifest.json') -Encoding utf8
    $zip = Join-Path $output "$name.zip"
    $newZip = Join-Path $run "$name.zip"
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [IO.Compression.ZipFile]::CreateFromDirectory($stage,$newZip,[IO.Compression.CompressionLevel]::Optimal,$false)
    if (-not $SkipSmoke) {
        # Unzip to an unrelated temporary location; do not rely on source helpers/PATH.
        $relocated = Join-Path ([IO.Path]::GetTempPath()) ('duplicate-finder-package-' + [guid]::NewGuid().ToString('N'))
        [IO.Compression.ZipFile]::ExtractToDirectory($newZip,$relocated)
        Push-Location $relocated
        $oldPath = $env:PATH
        try {
            $env:PATH = "$env:SystemRoot/System32;$env:SystemRoot"
            Invoke-Smoke (Join-Path $relocated 'duplicate-finder.exe') @('--help','--no-cache') | Out-Null
            $fixture = Join-Path $relocated '_smoke-fixture'
            New-Item -ItemType Directory -Path $fixture | Out-Null
            [IO.File]::WriteAllText((Join-Path $fixture 'a.txt'),'portable duplicate fixture')
            [IO.File]::WriteAllText((Join-Path $fixture 'b.txt'),'portable duplicate fixture')
            [IO.File]::WriteAllText((Join-Path $fixture 'c.txt'),'different content')
            $scan = Invoke-Smoke (Join-Path $relocated 'duplicate-finder.exe') @('--scan',$fixture,'--all','--exact','--no-cache')
            $scan = $scan | ConvertFrom-Json
            if ($scan.groups.Count -ne 1 -or $scan.groups[0].Count -ne 2) { throw 'Relocated exact scan returned incorrect groups' }
            if ($kind -eq 'Full') {
                & (Join-Path $relocated 'tools/python/python.exe') -B -c 'import numpy,PIL,onnxruntime,representations,semantic,media; print("portable runtime imports OK")'
                if ($LASTEXITCODE -ne 0) { throw 'Relocated Python runtime import smoke failed' }
                Invoke-Smoke (Join-Path $relocated 'duplicate-finder.exe') @('--capabilities','--no-cache') | Out-Null
                foreach ($tool in @('ffmpeg','ffprobe')) {
                    & (Join-Path $relocated "$tool.exe") -version | Out-Null
                    if ($LASTEXITCODE -ne 0) { throw "Relocated $tool failed" }
                }
                Invoke-Smoke (Join-Path $relocated 'duplicate-finder.exe') @('--analyze',$fixture,'--method','text','--no-cache') | Out-Null
            }
        } finally { $env:PATH = $oldPath; Pop-Location }
        # Delete only the verified GUID directory we just created, never a caller-supplied path.
        $safeTemp = [IO.Path]::GetFullPath($relocated)
        $tempRoot = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd('\') + '\'
        if (-not $safeTemp.StartsWith($tempRoot,[StringComparison]::OrdinalIgnoreCase) -or (Split-Path $safeTemp -Leaf) -notmatch '^duplicate-finder-package-[a-f0-9]{32}$') { throw 'Unsafe temporary cleanup path' }
        Remove-Item -LiteralPath $safeTemp -Recurse -Force
    }
    Move-Item -LiteralPath $newZip -Destination $zip -Force
    $hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $name.zip" | Set-Content "$zip.sha256" -Encoding ascii
    Write-Output "Packaged $zip ($((Get-Item $zip).Length) bytes) SHA256 $hash"
}
# Keep only ZIP artifacts after success; failures intentionally retain reviewable staging.
$safeRun = [IO.Path]::GetFullPath($run)
if (-not $safeRun.StartsWith(([IO.Path]::GetFullPath($output).TrimEnd('\') + '\'),[StringComparison]::OrdinalIgnoreCase) -or (Split-Path $safeRun -Leaf) -notmatch '^build-[a-f0-9]{32}$') { throw 'Unsafe staging cleanup path' }
Remove-Item -LiteralPath $safeRun -Recurse -Force
