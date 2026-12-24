# Builds and checks the release: the zip the in-app updater downloads and the
# installer for first installs. With -Publish it tags HEAD instead, so the
# Release workflow builds and publishes them.
#
#   .\scripts\release.ps1            # build, test and check both into dist\
#   .\scripts\release.ps1 -Publish   # tag HEAD with Cargo.toml's version and push it
#   .\scripts\release.ps1 -Publish -NotesFile notes.md   # with written release notes
#   .\scripts\release.ps1 -Local     # build here, then upload and publish without waiting for GitHub
#   .\scripts\release.ps1 -Local -NotesFile notes.md
#
# -Local pushes HEAD, uploads both files to a draft release and publishes it,
# which creates the tag. The Release workflow still starts for that tag but
# stops once it sees the release already has its zip.
#
# The installer needs Inno Setup 6 (winget install JRSoftware.InnoSetup).
# The Release workflow (.github/workflows/release.yml) runs this script
# without -Publish on GitHub, then uploads both files. The updater takes the
# latest non-draft, non-prerelease release, reads the zip's SHA-256 from
# GitHub's asset digest, and installs its rewording.exe, so the zip's name and
# layout must stay as they are.
param([switch]$Publish, [switch]$Local, [string]$NotesFile)
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path -Parent $PSScriptRoot)

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$tag = "v$version"

if ($Publish -and $Local) { throw 'Use -Publish or -Local, not both.' }
if ($Publish -or $Local) {
    if (git status --porcelain) { throw 'Commit your changes first: the release is tagged at HEAD.' }
    if (git tag --list $tag) { throw "$tag already exists. Bump the version in Cargo.toml." }
    gh release view $tag *> $null
    if ($LASTEXITCODE -eq 0) { throw "GitHub already has a release for $tag. Bump the version in Cargo.toml." }
    # Checked before the long build, so a missing file doesn't waste it.
    if ($NotesFile -and -not (Test-Path $NotesFile)) { throw "No notes file at $NotesFile" }
}

if ($Publish) {
    if ($NotesFile) {
        # A draft with the notes; the workflow adds the zip and publishes it.
        gh release create $tag --draft --title "Rewording $tag" --notes-file $NotesFile
        if ($LASTEXITCODE -ne 0) { throw 'gh release create failed' }
    }
    git tag $tag
    git push origin HEAD $tag
    if ($LASTEXITCODE -ne 0) { throw 'git push failed' }
    "Pushed $tag. The Release workflow builds and publishes it: gh run watch, or the repo's Actions tab."
    return
}

# Compilers record source paths (Rust for panics, llama.cpp's C++ for its
# asserts), and the usual cargo cache and Rust toolchain sit in the user's
# profile. Release builds get their own cache and target folder under
# target\dist, so no path names the user, and Rust's paths are mapped to
# short neutral ones too.
$dist = Join-Path $PWD 'target\dist'
$env:CARGO_HOME = Join-Path $dist 'cargo'
$env:CARGO_TARGET_DIR = $dist
$sysroot = (rustc --print sysroot).Trim()
# Link the VC++ runtime into the exe, and have llama.cpp do the same, so it
# starts on a PC without the Visual C++ Redistributable installed. The CMake
# Visual Studio generator ignores the -MT that LLAMA_STATIC_CRT adds to the
# compiler flags and uses its /MD default unless the runtime library is pinned.
$env:RUSTFLAGS = "-C target-feature=+crt-static --remap-path-prefix=$($env:CARGO_HOME)=cargo --remap-path-prefix=$sysroot=rust --remap-path-prefix=$PWD=rewording"
$env:LLAMA_STATIC_CRT = '1'
$env:CMAKE_MSVC_RUNTIME_LIBRARY = 'MultiThreaded'

# Tests can't use panic=abort dependencies and would build them all again, so
# dependencies are built to unwind and only the exe gets Cargo.toml's abort.
$env:CARGO_PROFILE_RELEASE_PANIC = 'unwind'

# A fresh llama.cpp build sometimes fails at vulkan-shaders-gen (MSB8066);
# running it again gets past it.
foreach ($attempt in 1..3) {
    cargo rustc --release --bin rewording -- -C panic=abort
    if ($LASTEXITCODE -eq 0) { break }
    if ($attempt -eq 3) { throw 'cargo build failed' }
}
# The tests share the release build's dependencies, so this is quick.
cargo test --release
if ($LASTEXITCODE -ne 0) { throw 'cargo test failed' }
$exe = Join-Path $PWD 'target\dist\release\rewording.exe'

# Shipping without the Visual C++ Redistributable means the exe must not
# import its DLLs at load time; fail here if one creeps back in.
$dumpbin = Get-Item "${env:ProgramFiles}\Microsoft Visual Studio\*\*\VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe" -ErrorAction SilentlyContinue |
    Select-Object -First 1
if (-not $dumpbin) { throw 'dumpbin.exe was not found under Visual Studio' }
$imports = & $dumpbin.FullName /dependents $exe
if ($LASTEXITCODE -ne 0) { throw 'dumpbin failed' }
$redist = $imports | Select-String -Pattern 'VCRUNTIME|MSVCP|vcomp'
if ($redist) { throw "rewording.exe imports Visual C++ runtime DLLs: $($redist -join ', ')" }

# Nothing that names this PC or its user goes out in what's released.
# (No git email set, as on GitHub's runners, exits 1; that mustn't become this script's result.)
$email = git config user.email
function Assert-NothingPersonal([string]$file) {
    $text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($file))
    foreach ($needle in @($env:USERNAME, $HOME, $env:COMPUTERNAME, $email) | Where-Object { $_ }) {
        if ($text.IndexOf($needle, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
            throw "$(Split-Path -Leaf $file) contains '$needle'. Find where it comes from before releasing."
        }
    }
}
Assert-NothingPersonal $exe

New-Item -ItemType Directory -Force dist | Out-Null
$zip = 'dist\rewording-windows-x64.zip'
Remove-Item $zip -ErrorAction SilentlyContinue
Compress-Archive -Path README.md, LICENSE, $exe -DestinationPath $zip -Force
$hash = (Get-FileHash $zip).Hash.ToLower()
"Built $zip for $tag ($([math]::Round((Get-Item $zip).Length / 1MB, 1)) MB, sha256 $hash)"

$iscc = @($env:ISCC, "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe", "$env:ProgramFiles\Inno Setup 6\ISCC.exe",
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe") | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if (-not $iscc) { throw 'Inno Setup 6 is needed for the installer: winget install JRSoftware.InnoSetup' }
& $iscc /Q "/DAppVersion=$version" "/DExecutable=$exe" "/DOutputDir=$(Join-Path $PWD 'dist')" installer\rewording.iss
if ($LASTEXITCODE -ne 0) { throw 'Inno Setup failed' }
$setup = Join-Path $PWD 'dist\rewording-setup-x64.exe'
Assert-NothingPersonal $setup
"Built dist\rewording-setup-x64.exe ($([math]::Round((Get-Item $setup).Length / 1MB, 1)) MB)"

if ($Local) {
    # The release points at HEAD's commit, so GitHub needs it first.
    git push origin HEAD
    if ($LASTEXITCODE -ne 0) { throw 'git push failed' }
    $commit = (git rev-parse HEAD).Trim()
    # @() keeps one flag an array; a bare string would splat as single characters.
    $notes = @(if ($NotesFile) { '--notes-file', $NotesFile } else { '--generate-notes' })
    # A draft first, so the updater never sees the release without its zip.
    gh release create $tag $zip $setup --draft --title "Rewording $tag" --target $commit @notes
    if ($LASTEXITCODE -ne 0) { throw 'gh release create failed' }
    # Publishing creates the tag on GitHub; the workflow it starts sees the zip and stops.
    gh release edit $tag --draft=false
    if ($LASTEXITCODE -ne 0) { throw "gh release edit failed; $tag is still a draft with both files" }
    git fetch --quiet origin tag $tag
    "Published $tag from this build."
}
exit 0
