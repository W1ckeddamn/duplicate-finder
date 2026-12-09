param([switch]$WithModels, [switch]$UpdateDependencies)
$ErrorActionPreference = 'Stop'
$projectRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$runtimeDir = Join-Path $PSScriptRoot 'python'
$downloadDir = Join-Path $PSScriptRoot 'downloads'
New-Item -ItemType Directory -Force -Path $runtimeDir,$downloadDir | Out-Null
$pythonExe = Join-Path $runtimeDir 'python.exe'
if (-not (Test-Path -LiteralPath $pythonExe)) {
    $archive = Join-Path $downloadDir 'python-3.12.10-embed-amd64.zip'
    Invoke-WebRequest 'https://www.python.org/ftp/python/3.12.10/python-3.12.10-embed-amd64.zip' -OutFile $archive
    if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant() -ne '4acbed6dd1c744b0376e3b1cf57ce906f9dc9e95e68824584c8099a63025a3c3') { throw 'Python runtime checksum mismatch' }
    Expand-Archive -LiteralPath $archive -DestinationPath $runtimeDir -Force
}
@('python312.zip','.','Lib/site-packages','../../helpers','import site') | Set-Content -LiteralPath (Join-Path $runtimeDir 'python312._pth') -Encoding ascii
if (-not (Test-Path -LiteralPath (Join-Path $runtimeDir 'Lib/site-packages/pip/__init__.py'))) {
    $bootstrap = Join-Path $downloadDir 'get-pip.py'
    Invoke-WebRequest 'https://bootstrap.pypa.io/get-pip.py' -OutFile $bootstrap
    & $pythonExe $bootstrap --no-warn-script-location
    if ($LASTEXITCODE -ne 0) { throw 'Project-local pip initialization failed' }
}
& $pythonExe -m pip install --disable-pip-version-check --no-warn-script-location setuptools wheel
if ($LASTEXITCODE -ne 0) { throw 'Local wheel builder initialization failed' }
$requirements = Join-Path $projectRoot 'helpers/requirements.lock'
if ($UpdateDependencies -or -not (Test-Path -LiteralPath $requirements)) { $requirements = Join-Path $projectRoot 'helpers/requirements.txt' }
& $pythonExe -m pip install --disable-pip-version-check --prefer-binary --no-build-isolation --no-warn-script-location -r $requirements
if ($LASTEXITCODE -ne 0) { throw 'Optional content dependency installation failed' }
if ($UpdateDependencies) { & $pythonExe -m pip freeze | Set-Content -LiteralPath (Join-Path $projectRoot 'helpers/requirements.lock') -Encoding utf8 }
if ($WithModels) {
    $modelDir = Join-Path $projectRoot 'models'
    New-Item -ItemType Directory -Force -Path $modelDir | Out-Null
    $models = @(
        @{Name='image.onnx'; Url='https://huggingface.co/Xenova/clip-vit-base-patch32/resolve/6b7c523703ae26e39be4b03774966f8571c7f523/onnx/vision_model_quantized.onnx'; Sha='583fd1110a514667812fee7d684952aaf82a99b959760c8d7dca7e0ab9839299'},
        @{Name='audio.onnx'; Url='https://huggingface.co/Xenova/clap-htsat-unfused/resolve/c28f2883575e590e04d3146ff0713c2448d691ba/onnx/audio_model_quantized.onnx'; Sha='3fcff2c8824e7bcb83a983f2a49edab3b60cbcf4872ac70efee517355173bd1f'}
    )
    foreach ($model in $models) {
        $destination = Join-Path $modelDir $model.Name
        if (-not (Test-Path -LiteralPath $destination)) { Invoke-WebRequest $model.Url -OutFile $destination }
        if ((Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash.ToLowerInvariant() -ne $model.Sha) { throw "Model checksum mismatch: $($model.Name)" }
    }
}
Write-Output "Optional content runtime ready: $pythonExe"
