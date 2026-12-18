param(
    [Parameter(Mandatory)][string]$Baseline,
    [Parameter(Mandatory)][string]$BaselineVersion,
    [Parameter(Mandatory)][string]$Candidate,
    [Parameter(Mandatory)][string]$NativeExe,
    [Parameter(Mandatory)][string]$ExpectedVersion,
    [Parameter(Mandatory)][string]$Scratch
)

$ErrorActionPreference = 'Stop'
$installDir = Join-Path $Scratch 'Installed Native'
$programs = [Environment]::GetFolderPath('Programs')
$shortcut = Join-Path $programs 'AetherFlow Native.lnk'
$exe = Join-Path $installDir 'aetherflow-desktop.exe'
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{12EFBF5D-943E-493A-9DCE-0891A27B83AF}_is1'
$dataDir = Join-Path $env:LOCALAPPDATA 'AetherFlowNative\Projects'
$sentinel = Join-Path $dataDir ("installer-smoke-" + [Guid]::NewGuid().ToString('N') + ".txt")
if ((Test-Path $installDir) -or (Test-Path $key) -or (Test-Path $shortcut)) {
    throw 'Tester requires a clean Windows runner; an existing installation was left untouched.'
}

function Invoke-Setup([string]$Path, [string]$Log, [bool]$Clean) {
    $argsList = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=`"$Log`"")
    if ($Clean) { $argsList += "/DIR=`"$installDir`"" }
    $p = Start-Process -FilePath $Path -ArgumentList $argsList -PassThru -Wait
    if ($p.ExitCode -ne 0) {
        Get-Content $Log -Tail 45 -ErrorAction SilentlyContinue
        throw "Setup returned $($p.ExitCode)."
    }
}
function Assert-Installed([string]$Version) {
    if (-not (Test-Path $exe -PathType Leaf)) { throw 'The installed EXE is missing.' }
    if ((Get-ItemProperty $key).DisplayVersion -ne $Version) { throw 'Wrong uninstall record version.' }
    if (-not (Test-Path $shortcut -PathType Leaf)) { throw 'The Start Menu shortcut is missing.' }
    $shell = New-Object -ComObject WScript.Shell
    $link = $shell.CreateShortcut($shortcut)
    if ($link.TargetPath -ne $exe -or $link.WorkingDirectory -ne $installDir) {
        throw 'The Start Menu shortcut does not target the chosen native install directory.'
    }
}
New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
Set-Content -LiteralPath $sentinel -Value 'user-project-fixture' -NoNewline
try {
    Invoke-Setup $Baseline (Join-Path $Scratch 'clean-install.log') $true
    Assert-Installed $BaselineVersion
    $baselineHash = (Get-FileHash -Algorithm SHA256 $exe).Hash
    if ($baselineHash -eq (Get-FileHash -Algorithm SHA256 $NativeExe).Hash) {
        throw 'Both installers contain the same native executable.'
    }
    $project = Join-Path $Scratch 'Saved Character Project'
    $witness = Join-Path $Scratch 'upgrade-witness.json'
    $projectProbe = Join-Path $PSScriptRoot 'verify_saved_project_ab.py'
    & python -B $projectProbe create $exe $project $witness
    if ($LASTEXITCODE -ne 0) { throw 'The installed baseline could not save the test character.' }
    # No /DIR on upgrade: the same AppId must recover the custom location.
    Invoke-Setup $Candidate (Join-Path $Scratch 'upgrade.log') $false
    Assert-Installed $ExpectedVersion
    if ((Get-FileHash $exe).Hash -ne (Get-FileHash $NativeExe).Hash) {
        throw 'The installed executable differs from the candidate payload.'
    }
    if ((Get-Content -Raw -LiteralPath $sentinel) -ne 'user-project-fixture') {
        throw 'Upgrade changed project data.'
    }

    & python -B $projectProbe reopen $exe $project $witness
    if ($LASTEXITCODE -ne 0) { throw 'The installed candidate could not reopen the exact baseline project.' }

    $p = Start-Process -FilePath $exe -WorkingDirectory $installDir -PassThru
    try {
        $watch = [Diagnostics.Stopwatch]::StartNew()
        $windowSeen = $false
        do {
            Start-Sleep -Milliseconds 500
            $p.Refresh()
            if ($p.HasExited) { throw "The installed application exited early: $($p.ExitCode)." }
            $windowSeen = $p.MainWindowHandle -ne [IntPtr]::Zero
        } until ($windowSeen -or $watch.Elapsed.TotalSeconds -ge 35)
        if (-not $windowSeen) { throw 'Windows did not report a visible main window from the installed application.' }
        Write-Output "Installed process exposed window: $($p.MainWindowTitle)"
    } finally {
        if (-not $p.HasExited) {
            if (-not $p.CloseMainWindow() -or -not $p.WaitForExit(5000)) {
                Stop-Process -Id $p.Id -Force
                $p.WaitForExit()
            }
        }
    }
    $uninstall = Join-Path $installDir 'unins000.exe'
    $un = Start-Process -FilePath $uninstall -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -Wait -PassThru
    if ($un.ExitCode -ne 0 -or (Test-Path $exe) -or (Test-Path $key) -or (Test-Path $shortcut)) {
        throw 'Uninstall did not remove the installed application and its own registration.'
    }
    if ((Get-Content -Raw -LiteralPath $sentinel) -ne 'user-project-fixture') {
        throw 'Uninstall changed project data.'
    }
    Write-Output 'Fresh install, distinct-binary upgrade, exact saved character reopen, Start Menu link, application window and project preservation passed.'
} finally {
    Remove-Item -LiteralPath $sentinel -Force -ErrorAction SilentlyContinue
}
