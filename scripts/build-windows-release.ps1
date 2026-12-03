param(
    [uri] $ServerUrl,
    [string] $CaCertificate
)
$ErrorActionPreference = 'Stop'

$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$previousFlags = $env:CARGO_ENCODED_RUSTFLAGS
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
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $previousFlags
    if ($deployment) {
        foreach ($name in 'server.json', 'tauri.deployment.json') {
            $file = Join-Path $deployment.FullName $name
            if (Test-Path -LiteralPath $file) { Remove-Item -LiteralPath $file }
        }
        [System.IO.Directory]::Delete($deployment.FullName)
    }
    Pop-Location
}
