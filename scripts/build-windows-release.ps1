param(
    [uri] $ServerUrl,
    [string] $CaCertificate,
    [switch] $SignedUpdate
)
$ErrorActionPreference = 'Stop'

$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$previousFlags = $env:CARGO_ENCODED_RUSTFLAGS
$previousSigningKey = $env:TAURI_SIGNING_PRIVATE_KEY
$remaps = @(
    @{ From = $env:USERPROFILE; To = '/build/profile' }
    @{ From = $env:TEMP; To = '/build/temp' }
    @{ From = $env:CARGO_HOME; To = '/build/cargo' }
    @{ From = $env:RUSTUP_HOME; To = '/build/rustup' }
    @{ From = $repo; To = '/build/ctalk' }
)
$flags = @('-Cstrip=debuginfo', '-Clink-arg=/PDBALTPATH:%_PDB%')
foreach ($mapping in $remaps) {
    if ($mapping.From) {
        $flags += "--remap-path-prefix=$($mapping.From)=$($mapping.To)"
        $flags += "--remap-path-prefix=$($mapping.From.Replace('\', '/'))=$($mapping.To)"
    }
}

Push-Location $repo
$deployment = $null
try {
    $arguments = @('--target', 'x86_64-pc-windows-msvc', '--ci')
    if ($CaCertificate -and !$ServerUrl) { throw 'Supply -ServerUrl with -CaCertificate.' }
    if ($SignedUpdate) {
        if ($ServerUrl) { throw 'Use -SignedUpdate for the public distribution.' }
        if (!$env:TAURI_SIGNING_PRIVATE_KEY) {
            $key = Join-Path $env:LOCALAPPDATA 'CTalkReleaseSigning/ctalk-public.key'
            if (!(Test-Path -LiteralPath $key -PathType Leaf)) { throw 'Set TAURI_SIGNING_PRIVATE_KEY to the C:Talk updater signing key.' }
            $env:TAURI_SIGNING_PRIVATE_KEY = $key
        }
        $arguments += @('--config', (Join-Path $repo 'apps/desktop/src-tauri/tauri.public-updater.json'))
    }
    if ($ServerUrl) {
        if (!$ServerUrl.IsAbsoluteUri -or $ServerUrl.Scheme -ne 'https' -or
            $ServerUrl.UserInfo -or $ServerUrl.Query -or $ServerUrl.Fragment -or $ServerUrl.AbsolutePath -ne '/') {
            throw 'Use an HTTPS server origin such as https://chat.example.test:18443.'
        }
        $deployment = New-Item -ItemType Directory -Path (Join-Path $env:TEMP ('ctalk-installer-' + [guid]::NewGuid()))
        $client = @{ serverUrl = $ServerUrl.AbsoluteUri.TrimEnd('/') }
        $configFile = Join-Path $deployment.FullName 'server.json'
        $resources = @{ $configFile = 'deployment/server.json' }
        if ($CaCertificate) {
            $certificate = (Resolve-Path -LiteralPath $CaCertificate).Path
            $pem = Get-Content -Raw -LiteralPath $certificate
            $publicOnly = '\A(?:\s*-----BEGIN CERTIFICATE-----\s+[A-Za-z0-9+/=\s]+-----END CERTIFICATE-----)+\s*\z'
            if ($pem -cnotmatch $publicOnly) { throw 'Provide a public PEM certificate chain only.' }
            $resources[$certificate] = 'deployment/server-ca.pem'
            $client.caCertificate = 'server-ca.pem'
        }
        [System.IO.File]::WriteAllText($configFile, ($client | ConvertTo-Json))
        $overlay = Join-Path $deployment.FullName 'tauri.deployment.json'
        [System.IO.File]::WriteAllText($overlay, (@{ bundle = @{ resources = $resources } } | ConvertTo-Json -Depth 4))
        $arguments += @('--config', $overlay)
    }
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
    pnpm release @arguments -- --locked
    if ($LASTEXITCODE -ne 0) { throw "Windows Release build exited with code $LASTEXITCODE." }
    if ($SignedUpdate) {
        $version = (Get-Content -Raw 'apps/desktop/src-tauri/tauri.conf.json' | ConvertFrom-Json).version
        $metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
        if ($LASTEXITCODE -ne 0) { throw 'Cargo could not resolve the release output directory.' }
        $bundle = Join-Path $metadata.target_directory "x86_64-pc-windows-msvc/release/bundle/nsis/CTalk_${version}_x64-setup.exe"
        $signature = (Get-Content -Raw -LiteralPath "$bundle.sig").Trim()
        $signatureText = [System.Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($signature))
        if ($signatureText -cnotmatch ('(?m)^trusted comment: [^\r\n]*[\t ]version:' + [regex]::Escape($version) + '(?:\s|$)')) {
            throw 'The installer signature must include the matching app version. Update the Tauri CLI.'
        }
        $asset = "CTalk-Setup-$version-x64.exe"
        $output = New-Item -ItemType Directory -Force -Path (Join-Path $repo "outputs/v$version-public")
        Copy-Item -LiteralPath $bundle -Destination (Join-Path $output.FullName $asset)
        Copy-Item -LiteralPath "$bundle.sig" -Destination (Join-Path $output.FullName "$asset.sig")
        $manifest = @{
            version = $version
            platforms = @{
                'windows-x86_64' = @{
                    url = "https://github.com/ChoongGhee/C-Talk-public/releases/download/v$version/$asset"
                    signature = $signature
                }
            }
        } | ConvertTo-Json -Depth 4
        [System.IO.File]::WriteAllText((Join-Path $output.FullName 'latest.json'), $manifest)
        Write-Output "Signed update files: $($output.FullName)"
    }
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $previousFlags
    $env:TAURI_SIGNING_PRIVATE_KEY = $previousSigningKey
    if ($deployment) {
        foreach ($name in 'server.json', 'tauri.deployment.json') {
            $file = Join-Path $deployment.FullName $name
            if (Test-Path -LiteralPath $file) { Remove-Item -LiteralPath $file }
        }
        [System.IO.Directory]::Delete($deployment.FullName)
    }
    Pop-Location
}
