//! Effective-capability decoding from `/proc/self/status`.
//!
//! Author: WeSeol-Ah
//!
//! We only decode the three capabilities the registry can depend on; the rest
//! are counted so a report shows the whole picture without becoming a syscall
//! wrapper.

//! Effective-capability decoding from `/proc/self/status`.
//!
//! We only decode the three capabilities the registry can depend on; the rest
//! are counted so a report shows the whole picture without becoming a syscall
//! wrapper.

pub const CAP_NET_ADMIN: u8 = 12;
pub const CAP_NET_RAW: u8 = 13;
pub const CAP_SYS_ADMIN: u8 = 21;

const CAP_COUNT: u8 = 41;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Capabilities {
    mask: u64,
}

impl Capabilities {
    /// Parses a `CapEff:` line value. Returns `None` on malformed input.
    pub fn parse_hex(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > 16 {
            return None;
        }
        u64::from_str_radix(trimmed, 16).ok().map(|mask| Self { mask })
    }

    pub fn has(self, cap: u8) -> bool {
        cap < 64 && (self.mask >> cap) & 1 == 1
    }

    pub fn any(self, caps: &[u8]) -> bool {
        caps.iter().any(|cap| self.has(*cap))
    }

    pub fn granted(self) -> Vec<String> {
        (0..CAP_COUNT)
            .filter(|cap| self.has(*cap))
            .map(|cap| match cap {
                CAP_NET_ADMIN => "cap_net_admin".to_string(),
                CAP_NET_RAW => "cap_net_raw".to_string(),
                CAP_SYS_ADMIN => "cap_sys_admin".to_string(),
                other => format!("cap_{other}"),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_net_raw() {
        // 1 << 13
        let caps = Capabilities::parse_hex("2000").expect("valid hex");
        assert!(caps.has(CAP_NET_RAW));
        assert!(!caps.has(CAP_NET_ADMIN));
    }

    #[test]
    fn rejects_garbage() {
        assert!(Capabilities::parse_hex("zz").is_none());
        assert!(Capabilities::parse_hex("").is_none());
        assert!(Capabilities::parse_hex("1".repeat(20).as_str()).is_none());
    }

    #[test]
    fn empty_mask_grants_nothing() {
        let caps = Capabilities::parse_hex("0").expect("valid hex");
        assert!(caps.granted().is_empty());
    }
}
