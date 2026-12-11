# Check the Authenticode signatures of the PE files under -Root, or of the one -File: each must be
# Valid, and a file Microsoft did not sign must have a subject naming -Publisher. A -File is
# also timestamped and has no Microsoft exemption. Exits 1 if any file fails.
param([string]$Root, [string]$File, [Parameter(Mandatory)][string]$Publisher)
$ErrorActionPreference = 'Stop'
$files = if ($File) { Get-Item $File } else { Get-ChildItem $Root -Recurse -File -Include *.exe, *.dll }
$bad = 0
foreach ($f in $files) {
    $s = Get-AuthenticodeSignature $f.FullName
    $subject = if ($s.SignerCertificate) { $s.SignerCertificate.Subject } else { '' }
    $microsoft = -not $File -and $subject -match 'O=Microsoft Corporation(,|$)'
    $why = @()
    if ($s.Status -ne 'Valid') { $why += "status $($s.Status)" }
    if (-not $microsoft -and $subject -notmatch "CN=$([regex]::Escape($Publisher))(,|$)") { $why += "signer '$subject' is not $Publisher" }
    if ($File -and -not $s.TimeStamperCertificate) { $why += 'no timestamp' }
    if ($why) { "REJECTED $($f.Name): $($why -join '; ')"; $bad++ } else { "accepted $($f.Name) | $subject" }
}
"$bad files rejected"
exit ([int]($bad -gt 0))
