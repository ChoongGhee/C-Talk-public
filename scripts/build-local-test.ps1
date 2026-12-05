$ErrorActionPreference = 'Stop'

$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$target = 'x86_64-pc-windows-msvc'
$previousFlags = $env:CARGO_ENCODED_RUSTFLAGS
$flags = @('-Cstrip=debuginfo', '-Clink-arg=/PDBALTPATH:%_PDB%')
$remaps = @(
    @{ From = $env:USERPROFILE; To = '/build/profile' }
    @{ From = $env:TEMP; To = '/build/temp' }
    @{ From = $env:CARGO_HOME; To = '/build/cargo' }
    @{ From = $env:RUSTUP_HOME; To = '/build/rustup' }
    @{ From = $repo; To = '/build/ctalk' }
)
foreach ($mapping in $remaps) {
    if ($mapping.From) {
        $flags += "--remap-path-prefix=$($mapping.From)=$($mapping.To)"
        $flags += "--remap-path-prefix=$($mapping.From.Replace('\\', '/'))=$($mapping.To)"
    }
}

Push-Location $repo
try {
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
    $config = Join-Path $repo 'apps/desktop/src-tauri/tauri.local-test.json'
    pnpm release --target $target --ci --no-bundle --features multi-client-test --config $config -- --locked
    if ($LASTEXITCODE -ne 0) { throw 'Could not build the local test client.' }
    cargo build --locked --release --target $target -p ctalk-test-server
    if ($LASTEXITCODE -ne 0) { throw 'Could not build the local test server.' }

    $metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Could not locate the release binaries.' }
    $bins = Join-Path $metadata.target_directory "$target/release"
    $version = (Get-Content -Raw 'apps/desktop/src-tauri/tauri.conf.json' | ConvertFrom-Json).version
    $output = New-Item -ItemType Directory -Force -Path (Join-Path $repo 'outputs/local-test')
    $name = "CTalk-Local-Test-$version-x64"
    $bundle = New-Item -ItemType Directory -Force -Path (Join-Path $output.FullName $name)
    Copy-Item -LiteralPath (Join-Path $bins 'CTalk.exe') -Destination (Join-Path $bundle.FullName 'CTalk-multi-test.exe')
    Copy-Item -LiteralPath (Join-Path $bins 'ctalk-test-server.exe') -Destination $bundle.FullName
    foreach ($file in 'Start-Test.bat', 'README.txt') {
        Copy-Item -LiteralPath (Join-Path $repo "deploy/local-test/$file") -Destination $bundle.FullName
    }
    $files = 'CTalk-multi-test.exe', 'ctalk-test-server.exe', 'Start-Test.bat', 'README.txt'
    $archive = Join-Path $output.FullName "$name.zip"
    Compress-Archive -LiteralPath ($files | ForEach-Object { Join-Path $bundle.FullName $_ }) -DestinationPath $archive -Force
    Write-Output $archive
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $previousFlags
    Pop-Location
}
