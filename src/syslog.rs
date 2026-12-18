//! Windows System event log: errors and warnings since a given moment, split into "relevant to the card" (PCI, DMA,
//! IOMMU, WHEA hardware errors, our driver) and everything else.
use std::process::Command;
use std::time::SystemTime;

pub struct LogCheck {
    pub relevant: Vec<String>,
    pub other: Vec<String>,
    pub error: Option<String>,
}

pub fn since(t: SystemTime) -> LogCheck {
    let secs_ago = SystemTime::now().duration_since(t).map(|d| d.as_secs() + 5).unwrap_or(3600);
    let ps = format!(
        "$ErrorActionPreference='SilentlyContinue'; Get-WinEvent -FilterHashtable @{{LogName='System'; StartTime=(Get-Date).AddSeconds(-{secs_ago})}} | \
         Where-Object {{ $_.Level -le 3 }} | ForEach-Object {{ $_.ProviderName + '|' + $_.Id + '|' + (($_.Message -split \"`n\")[0]).Trim() }}"
    );
    let out = Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &ps]).output();
    let mut r = LogCheck { relevant: vec![], other: vec![], error: None };
    match out {
        Ok(o) => {
            for line in String::from_utf8_lossy(&o.stdout).lines().map(str::trim).filter(|l| !l.is_empty()) {
                let l = line.to_lowercase();
                let hit = ["pci", "dma", "iommu", "whea", "mcpubar", "kernel-pnp"].iter().any(|k| l.contains(k));
                if hit { r.relevant.push(line.to_string()) } else { r.other.push(line.to_string()) }
            }
        }
        Err(e) => r.error = Some(e.to_string()),
    }
    r
}
