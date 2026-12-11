# Checks selftest-verdict.ps1 against the failures the arm64 runner gives: the arm64 excuses take
# exactly those, and nothing else is excused. Run with pwsh; exits non-zero on the first wrong verdict.
$ErrorActionPreference = 'Stop'
$verdict = Join-Path $PSScriptRoot 'selftest-verdict.ps1'
$excuses = & (Join-Path $PSScriptRoot 'arm64-excuses.ps1')
$dir = Join-Path ([IO.Path]::GetTempPath()) ("verdict-test-" + [guid]::NewGuid())
New-Item -ItemType Directory $dir | Out-Null
function Verdict([string[]]$failing, [int]$exitCode, [hashtable]$excuse) {
    $steps = @(@{ Name = 'a step that passes'; Ok = $true }) + @($failing | ForEach-Object { @{ Name = $_; Ok = $false } })
    @{ steps = $steps } | ConvertTo-Json -Depth 4 | Set-Content (Join-Path $dir 'selftest.json')
    $global:LASTEXITCODE = 0
    $null = & $verdict -Out $dir -ExitCode $exitCode -Excuse $excuse
    $LASTEXITCODE
}
function Expect([int]$want, [int]$got, [string]$what) {
    if ($want -ne $got) { throw "FAILED: $what (verdict $got, wanted $want)" }
    "ok: $what"
}
try {
    $focus = @('window is the foreground window', 'about: the right arrow steps to the next scene',
        'about: Ctrl+C copies them too', 'about: typing hinv slides the host inventory over the credits')
    if ((($focus | Sort-Object) -join '|') -ne ((@($excuses.Keys) | Sort-Object) -join '|')) { throw 'FAILED: the arm64 excuses are not the four focus steps' }
    'ok: the arm64 excuses are the four focus steps'
    Expect 0 (Verdict $focus $focus.Count $excuses) 'the arm64 runner failing only its focus steps passes'
    Expect 1 (Verdict $focus $focus.Count @{}) 'the same failures with no excuses fail'
    Expect 1 (Verdict ($focus + 'about: the cube turns') ($focus.Count + 1) $excuses) 'a failure outside the excuses fails'
    Expect 1 (Verdict $focus 0 $excuses) 'an exit code that disagrees with the failed steps fails'
    "verdict checks passed"
} finally { Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue }
exit 0
