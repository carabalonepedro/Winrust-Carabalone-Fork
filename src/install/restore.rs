//! The restore point's script and what is told when it fails. Alone in a file so that its tests run without the installer.

pub(crate) const PS: &str = include_str!("checkpoint.ps1");

/// The message of a failed script without the script itself.
pub(crate) fn only_why(e: &str, script: &str) -> String {
    e.split_once(script).map_or(e, |(_, why)| why.trim_start_matches(": ")).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs};

    fn out(script: &str) -> Result<String, String> {
        let o = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .output()
            .map_err(|e| e.to_string())?;
        let said = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if o.status.success() { Ok(said) } else { Err(said + &String::from_utf8_lossy(&o.stderr)) }
    }

    /// The script with everything that touches Windows played by functions of the same names. What they did, or why it failed.
    fn play(
        on: bool,
        may: bool,
        often: &str,
        old_hours: Option<u32>,
        broken: bool,
    ) -> (Result<String, String>, String) {
        let b = |x| if x { "$true" } else { "$false" };
        let log = env::temp_dir().join(format!("wr-restore-{}-{on}{may}{broken}{}", std::process::id(), often.len()));
        let old = old_hours.map_or(String::new(), |h| {
            format!("$global:points = @(New-Object psobject -Property @{{ SequenceNumber = 7; CreationTime = (Get-Date).AddHours(-{h}) }} | Add-Member -PassThru ScriptMethod ConvertToDateTime {{ param($t) $t }})")
        });
        let script = format!(
            r"$global:sron = {}; $global:freq = {often}; $global:points = @(); {old}
function Note($t) {{ [IO.File]::AppendAllText('{}', $t + ';') }}
function Get-ComputerRestorePoint {{ $global:points }}
function Checkpoint-Computer {{ param($Description, $RestorePointType, $WarningAction)
    if (-not $global:sron) {{ throw 'protection is off' }}
    if ({}) {{ return }}
    if ($global:freq -ne 0 -and $global:points) {{ return }}
    Note 'point'
    $global:points += New-Object psobject -Property @{{ SequenceNumber = 8; CreationTime = Get-Date }} | Add-Member -PassThru ScriptMethod ConvertToDateTime {{ param($t) $t }} }}
function Enable-ComputerRestore {{ param($Drive) if (-not {}) {{ throw 'not allowed' }}; Note ('on ' + $Drive); $global:sron = $true }}
function Get-ItemProperty {{ param($Path, $Name, $ErrorAction) New-Object psobject -Property @{{ SystemRestorePointCreationFrequency = $global:freq }} }}
function Set-ItemProperty {{ param($Path, $Name, $Value, $Type) Note ('set ' + $Value); $global:freq = $Value }}
function Remove-ItemProperty {{ param($Path, $Name) Note 'remove'; $global:freq = $null }}
function Start-Sleep {{ param($Milliseconds) }}
{PS}",
            b(on),
            log.display(),
            b(broken),
            b(may)
        );
        let r = out(&script);
        let did = fs::read_to_string(&log).unwrap_or_default();
        let _ = fs::remove_file(log);
        (r, did)
    }

    #[test]
    fn a_restore_point_is_made_every_time() {
        // off, as Windows leaves it on many computers: turned on
        let (r, did) = play(false, true, "$null", None, false);
        assert_eq!((r.is_ok(), &*did), (true, r"set 0;on C:\;point;remove;"), "{r:?}");
        // one from an hour ago does not stand in the way
        let (r, did) = play(true, true, "1440", Some(1), false);
        assert_eq!((r.is_ok(), &*did), (true, "set 0;point;set 1440;"), "{r:?}");
        // Windows makes none after all: the recent one will do, an old one will not
        assert!(play(true, true, "0", Some(1), true).0.is_ok());
        assert!(play(true, true, "0", Some(30), true).0.unwrap_err().starts_with("no restore point from the last 24"));
        // an administrator forbids it: said in a line, not with the whole script
        let (r, did) = play(false, false, "$null", None, false);
        let e = r.unwrap_err();
        assert!(e.starts_with("protection is off / not allowed") && !e.contains("function"), "{e}");
        assert_eq!(did, "set 0;remove;");
    }

    #[test]
    fn a_failure_is_told_without_the_script() {
        assert_eq!(only_why("powershell -Command a; b: protection is off", "a; b"), "protection is off");
        assert_eq!(only_why("Checkpoint-Computer: > 120 s", "a; b"), "Checkpoint-Computer: > 120 s");
    }
}
