//! Child environment and proot invocation.
//!
//! Author: WeSeol-Ah

use std::path::Path;

use crate::paths;

/// Environment every job runs with. Built fresh so no host variable leaks in.
pub fn child_env(prefix: &Path, rootfs: &Path) -> Vec<(String, String)> {
    vec![
        ("HOME".into(), "/root".into()),
        (
            "PATH".into(),
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into(),
        ),
        ("TERM".into(), "xterm-256color".into()),
        ("LANG".into(), "C.UTF-8".into()),
        ("TMPDIR".into(), "/tmp".into()),
        (
            "PROOT_TMP_DIR".into(),
            prefix.join("tmp").to_string_lossy().into_owned(),
        ),
        (
            "PROOT_L2S_DIR".into(),
            paths::var_dir(prefix)
                .join(".l2s")
                .to_string_lossy()
                .into_owned(),
        ),
        ("KC_ROOTFS".into(), rootfs.to_string_lossy().into_owned()),
    ]
}

/// argv prefix that enters the rootfs.
pub fn proot_prefix(prefix: &Path, rootfs: &Path) -> Vec<String> {
    let host_tmp = prefix.join("tmp").to_string_lossy().into_owned();
    vec![
        "--link2symlink".into(),
        "--kill-on-exit".into(),
        "--rootfs".into(),
        rootfs.to_string_lossy().into_owned(),
        "-0".into(),
        "-w".into(),
        "/root".into(),
        "-b".into(),
        "/dev".into(),
        "-b".into(),
        "/proc".into(),
        "-b".into(),
        "/sys".into(),
        "-b".into(),
        format!("{host_tmp}:/tmp"),
        "-b".into(),
        format!("{host_tmp}:/dev/shm"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_is_complete() {
        let env = child_env(Path::new("/p"), Path::new("/p/var/lib/proot-distro/kali"));
        let keys: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
        for want in ["HOME", "PATH", "TMPDIR", "PROOT_TMP_DIR"] {
            assert!(keys.contains(&want));
        }
    }

    #[test]
    fn proot_prefix_binds_tmp_and_root() {
        let argv = proot_prefix(Path::new("/p"), Path::new("/p/r"));
        assert!(argv.contains(&"--link2symlink".to_string()));
        assert!(argv.iter().any(|a| a.ends_with(":/tmp")));
        assert!(argv.iter().any(|a| a.ends_with(":/dev/shm")));
    }
}
