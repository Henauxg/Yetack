# Builds the app, then copies its speech library's DLLs into the speech folder beside it,
# target\<profile>\speech, where the app looks for them, as in the Windows zip. Cargo's build output
# names the folder the library's build script installed them in, whatever the layout of Cargo's
# build folder. A second argument names the app's features, such as gpu for the release, which
# adds ggml-vulkan.dll.
param(
    [ValidateSet("debug", "release")]
    [string]$BuildProfile = "release",
    [string]$Features = ""
)
# With plain json, the compiler's errors and warnings would stay in the captured output.
$flags = @("build", "-p", "cockpit_desktop", "--message-format=json-render-diagnostics")
if ($BuildProfile -eq "release") {
    $flags += "--release"
}
if ($Features) {
    $flags += @("--features", $Features)
}
$messages = cargo @flags
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}
$installed = $null
$app = $null
foreach ($line in $messages) {
    if ($line -match '"reason":"build-script-executed"' -and $line -match '#transcribe-cpp-sys@') {
        $installed = ($line | ConvertFrom-Json).out_dir
    } elseif ($line -match '"reason":"compiler-artifact"' -and $line -match '"executable":"') {
        $artifact = $line | ConvertFrom-Json
        if ($artifact.target.name -eq "yetack-desktop") {
            $app = $artifact.executable
        }
    }
}
if (-not $installed) {
    throw "Cargo's build output names no folder for transcribe-cpp-sys."
}
if (-not $app) {
    throw "Cargo's build output names no yetack-desktop.exe."
}

# -LiteralPath, since a folder name can hold [ and ], which -Path reads as a wildcard.
$bin = Join-Path $installed "bin"
$dlls = @(Get-ChildItem -ErrorAction Stop -LiteralPath $bin -Filter *.dll)
if ($dlls.Name -notcontains "transcribe.dll") {
    throw "$bin holds no transcribe.dll."
}
$speech = Join-Path (Split-Path -Parent $app) "speech"
New-Item -ErrorAction Stop -ItemType Directory -Force -Path $speech | Out-Null
Get-ChildItem -ErrorAction Stop -LiteralPath $speech -Filter *.dll | Remove-Item -ErrorAction Stop
$dlls | Copy-Item -ErrorAction Stop -Destination $speech
Write-Output "Copied the speech library's DLLs into $speech."
