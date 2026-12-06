$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false

function Find-ResourceCompiler {
    $sdkKeys = @(
        'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows Kits\Installed Roots'
        'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots'
    )
    foreach ($key in $sdkKeys) {
        $sdk = Get-ItemPropertyValue -LiteralPath $key -Name KitsRoot10 -ErrorAction SilentlyContinue
        if (!$sdk) { continue }

        $compiler = Get-ChildItem -LiteralPath (Join-Path $sdk 'bin') -Directory -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -as [version] } |
            Sort-Object { [version]$_.Name } -Descending |
            ForEach-Object { Join-Path $_.FullName 'x64\rc.exe' } |
            Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
            Select-Object -First 1
        if ($compiler) { return $compiler }
    }

    throw 'Windows SDK resource compiler (rc.exe) was not found. Install the Windows SDK or set RC to its rc.exe path.'
}

$projectDir = Split-Path -Parent $PSScriptRoot
$targetDir = Join-Path $projectDir 'target'
$triple = 'x86_64-pc-windows-msvc'
$exeName = 'loopexit-clock.exe'
$releaseDir = Join-Path $targetDir 'dist'
$outputPath = Join-Path $releaseDir $exeName

$targetRoot = New-Item -ItemType Directory -Path $targetDir -Force
if ($targetRoot.Attributes -band [IO.FileAttributes]::ReparsePoint) {
    throw "The target directory must be a regular directory: $targetDir"
}
$buildDir = New-Item -ItemType Directory -Path (Join-Path $targetRoot.FullName ('release-build-' + [guid]::NewGuid().ToString('N')))
$originalRc = $env:RC

try {
    if (!$originalRc -and !(Get-Command rc.exe -CommandType Application -ErrorAction SilentlyContinue)) {
        $env:RC = Find-ResourceCompiler
    }

    Push-Location -LiteralPath $projectDir
    try {
        $timer = [Diagnostics.Stopwatch]::StartNew()
        # Rust's MSVC linker can emit a PDB even when release debug info is disabled.
        cargo rustc --locked --release --bin loopexit-clock --jobs 1 --target $triple `
            --target-dir $buildDir.FullName -- -C 'link-arg=/DEBUG:NONE'
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        $timer.Stop()
    } finally {
        Pop-Location
    }

    $exe = Get-Item -LiteralPath (Join-Path $buildDir.FullName "$triple\release\$exeName")
    $result = [pscustomobject]@{
        Path = $outputPath
        Bytes = $exe.Length
        BuildSeconds = [Math]::Round($timer.Elapsed.TotalSeconds, 2)
        SHA256 = (Get-FileHash -LiteralPath $exe.FullName -Algorithm SHA256).Hash
    }

    New-Item -ItemType Directory -Path $releaseDir -Force | Out-Null
    if ([IO.File]::Exists($outputPath)) {
        [IO.File]::Replace($exe.FullName, $outputPath, [NullString]::Value)
    } else {
        [IO.File]::Move($exe.FullName, $outputPath)
    }
} finally {
    $env:RC = $originalRc
    $scratch = Get-Item -LiteralPath $buildDir.FullName
    if ($scratch.Parent.FullName -ne $targetRoot.FullName -or
        ($scratch.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Refusing to remove an unexpected temporary directory: $($scratch.FullName)"
    }
    Remove-Item -LiteralPath $scratch.FullName -Recurse -Force
}

$result
