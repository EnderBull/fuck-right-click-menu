//! Exercise the shipped PowerShell control flow with in-memory process doubles.
//! No Shell registration, terminal launch, profile, network or test files.
#![cfg(windows)]

#[test]
fn windows_powershell_handoff_outcomes() {
    let script = frcm_core::find_template("open_terminal_here")
        .unwrap()
        .helper_script
        .unwrap();
    let start = "[Diagnostics.Process]::Start($start)";
    assert_eq!(script.matches(start).count(), 2);
    let body = script
        .replace(start, "(Start-TestProcess $start)")
        .replace("[IO.File]::Exists($wt)", "($case -ne 'absent')");
    assert!(!body.contains("::Start("));
    let harness = r#"
$ErrorActionPreference = 'Stop'
function Start-TestProcess($spec) {
    $script:calls += [IO.Path]::GetFileName($spec.FileName)
    if ($spec.WorkingDirectory -cne $folder) { throw 'directory changed' }
    if ($spec.FileName -eq $wt) {
        if ($case -eq 'nohandle') { return $null }
        $p = [pscustomobject]@{ExitCode = [int]($case -ne 'ok')}
        Add-Member -InputObject $p -MemberType ScriptMethod -Name WaitForExit -Value {
            param($timeout)
            if ($timeout -le 0 -or $timeout -gt 3000) { throw 'wait not bounded' }
            return $case -ne 'timeout'
        }
        Add-Member -InputObject $p -MemberType ScriptMethod -Name Dispose -Value {
            $script:disposed = $true
        }
        return $p
    }
}
function Test-Template {
__BODY__
}
$folder = 'C:\test [1] & $()'
foreach ($case in 'ok','timeout','nohandle','fail','absent') {
    $script:calls = @()
    $script:disposed = $false
    Test-Template ($folder + '|')
    $expected = switch ($case) {
        'fail' { 'wt.exe,powershell.exe' }
        'absent' { 'powershell.exe' }
        default { 'wt.exe' }
    }
    if (($script:calls -join ',') -ne $expected) { throw $case }
    if ($script:disposed -ne ($case -in 'ok','timeout','fail')) { throw 'handle lifetime' }
}
Write-Output 'handoff-ok'
"#;
    let shell = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let output = std::process::Command::new(shell)
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(harness.replace("__BODY__", &body))
        .output()
        .expect("Windows PowerShell 5.1");
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "handoff-ok",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
