use std::net::IpAddr;

use anyhow::{Context, Result};
use ipnet::IpNet;

pub fn parse_cidrs(text: &str) -> Result<Vec<IpNet>> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(parse_cidr)
        .collect()
}

fn parse_cidr(entry: &str) -> Result<IpNet> {
    if let Ok(net) = entry.parse::<IpNet>() {
        return Ok(net.trunc());
    }
    let ip: IpAddr = entry
        .parse()
        .with_context(|| format!("invalid CIDR or IP: {entry}"))?;
    Ok(IpNet::from(ip))
}

pub struct Allowlist {
    nets: Vec<IpNet>,
}

impl Allowlist {
    pub fn new(nets: Vec<IpNet>) -> Self {
        Self { nets }
    }

    pub fn from_entries(entries: &[String]) -> Result<Self> {
        let mut nets = Vec::new();
        for entry in entries {
            nets.extend(parse_cidrs(entry)?);
        }
        Ok(Self::new(nets))
    }

    pub fn allows_strict(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        self.nets.iter().any(|n| n.contains(&ip))
    }

    pub fn allows(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        self.nets.is_empty() || self.nets.iter().any(|n| n.contains(&ip))
    }
}
