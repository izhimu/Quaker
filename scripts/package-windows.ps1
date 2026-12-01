param([string]$Tag)
$ErrorActionPreference = "Stop"
Push-Location (Join-Path $PSScriptRoot "..")
try {
    $desktop = cargo pkgid --locked --manifest-path desktop/Cargo.toml
    if ($LASTEXITCODE -ne 0) { throw "Cannot read desktop package version" }
    $version = ($desktop -split "@")[-1]
    $backend = cargo pkgid --locked
    if ($LASTEXITCODE -ne 0 -or ($backend -split "@")[-1] -ne $version -or ($Tag -and $Tag -ne "v$version")) {
        throw "Release version mismatch"
    }
    $build = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "desktop/target" }
    # Link the MSVC runtime into the executable so ZIP users can run it on a clean machine.
    $previousFlags = $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS
    try {
        $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = "$previousFlags -Ctarget-feature=+crt-static".Trim()
        cargo build --release --locked --manifest-path desktop/Cargo.toml --bin quaker --target-dir $build --target x86_64-pc-windows-msvc
        if ($LASTEXITCODE -ne 0) { throw "Cargo build failed" }
    } finally {
        $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = $previousFlags
    }
    $binary = (Resolve-Path "$build/x86_64-pc-windows-msvc/release/quaker.exe").Path
    $actual = & $binary --version
    if ($LASTEXITCODE -ne 0 -or $actual -ne "Quaker $version") { throw "Executable version mismatch" }
    New-Item -ItemType Directory -Force target/dist | Out-Null
    $prefix = "target/dist/quaker-$version-windows-x86_64"
    wix build -arch x64 -d "Version=$version" -d "Binary=$binary" scripts/windows/quaker.wxs -pdbtype none -o "$prefix.msi"
    if ($LASTEXITCODE -ne 0) { throw "WiX MSI build failed" }

    wix build -arch x64 -ext WixToolset.Bal.wixext/4.0.6 -d "Version=$version" -d "Msi=$prefix.msi" scripts/windows/setup.wxs -pdbtype none -o "$prefix-Setup.exe"
    if ($LASTEXITCODE -ne 0) { throw "WiX Setup.exe build failed" }

    $stage = New-Item -ItemType Directory (Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString()))
    try {
        New-Item -ItemType Directory "$stage/skills/quaker", "$stage/licenses" | Out-Null
        Copy-Item $binary "$stage/quaker.exe"
        Copy-Item skills/quaker/SKILL.md "$stage/skills/quaker/"
        Copy-Item desktop/licenses/gpui-input-APACHE-2.0.txt "$stage/licenses/"
        Compress-Archive -Path "$stage/*" -DestinationPath "$prefix-portable.zip" -Force
    } finally {
        Remove-Item -LiteralPath $stage.FullName -Recurse -Force
    }
} finally {
    Pop-Location
}
