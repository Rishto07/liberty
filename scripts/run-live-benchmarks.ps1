# Secure Windows terminal input for the LIBERTY benchmark runner.
param(
    [string]$Model = "",
    [ValidateRange(1, 65535)][int]$Port = 8787,
    [ValidateSet("A", "B", "C", "D")][string[]]$Tasks = @("B", "C", "D"),
    [ValidateRange(30, 600)][int]$Timeout = 240,
    [switch]$CheckAuth
)
$ErrorActionPreference = "Stop"
$priorToken = [Environment]::GetEnvironmentVariable("LIBERTY_LOCAL_TOKEN", "Process")
$secureToken = $null
$result = 2
try {
    $secureToken = Read-Host "Paste current LIBERTY Client Credential (hidden)" -AsSecureString
    $env:LIBERTY_LOCAL_TOKEN = [System.Net.NetworkCredential]::new("", $secureToken).Password
    $runnerArgs = @(
        (Join-Path $PSScriptRoot "run_live_benchmarks.py"),
        "--credential-env", "--port", "$Port", "--timeout", "$Timeout", "--tasks"
    ) + $Tasks
    if ($Model) { $runnerArgs += @("--model", $Model) }
    if ($CheckAuth) { $runnerArgs += "--check-auth" }
    & python @runnerArgs
    $result = $LASTEXITCODE
}
finally {
    [Environment]::SetEnvironmentVariable("LIBERTY_LOCAL_TOKEN", $priorToken, "Process")
    if ($null -ne $secureToken) { $secureToken.Dispose() }
}
exit $result
