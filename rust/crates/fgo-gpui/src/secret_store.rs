//! OS Keychain persistence for the `fgo-server` member runner token (never stored in JSON/git).

#[cfg(target_os = "macos")]
const SERVICE: &str = "com.fgo-autoplay.fga";
#[cfg(target_os = "macos")]
const MEMBER_ACCOUNT: &str = "fgo-server-member-token";

/// Validate a bearer token before passing it to `/usr/bin/security -i`.
pub(crate) fn is_safe_keychain_token(token: &str) -> bool {
    token.len() >= 32
        && token.len() <= 512
        && token
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\'' | b'\\'))
}

#[cfg(target_os = "macos")]
fn format_store_command(service: &str, account: &str, token: &str) -> Result<String, String> {
    if !is_safe_keychain_token(token) {
        return Err("成员密钥格式无效，未写入钥匙串。".into());
    }
    Ok(format!(
        "add-generic-password -U -s \"{service}\" -a \"{account}\" -w \"{token}\"\n"
    ))
}

#[cfg(target_os = "macos")]
pub fn load_member_token() -> Option<String> {
    let out = std::process::Command::new("/usr/bin/security")
        .args([
            "find-generic-password",
            "-s",
            SERVICE,
            "-a",
            MEMBER_ACCOUNT,
            "-w",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let tok = String::from_utf8(out.stdout).ok()?.trim().to_string();
    is_safe_keychain_token(&tok).then_some(tok)
}

#[cfg(target_os = "macos")]
pub fn save_member_token(token: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let cmd_line = format_store_command(SERVICE, MEMBER_ACCOUNT, token.trim())?;
    let mut child = Command::new("/usr/bin/security")
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "无法调用 macOS 钥匙串命令。".to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(cmd_line.as_bytes())
            .map_err(|_| "写入钥匙串失败。".to_string())?;
    }
    let out = child
        .wait_with_output()
        .map_err(|_| "等待钥匙串响应失败。".to_string())?;
    if !out.status.success() || !out.stderr.is_empty() {
        return Err("保存成员密钥到 macOS 钥匙串失败。".into());
    }
    // Confirm it can be read back cleanly (security -i can exit 0 on syntax errors).
    if load_member_token().as_deref() != Some(token.trim()) {
        return Err("钥匙串校验未通过，未能持久化成员密钥。".into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn delete_member_token() -> Result<(), String> {
    let out = std::process::Command::new("/usr/bin/security")
        .args(["delete-generic-password", "-s", SERVICE, "-a", MEMBER_ACCOUNT])
        .output()
        .map_err(|_| "无法调用 macOS 钥匙串命令。".to_string())?;
    // Exit code 44 means item not found (already cleared).
    if out.status.success() || out.status.code() == Some(44) {
        Ok(())
    } else {
        Err("从 macOS 钥匙串清除成员密钥失败。".into())
    }
}

#[cfg(not(target_os = "macos"))]
pub fn load_member_token() -> Option<String> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn save_member_token(_token: &str) -> Result<(), String> {
    Err("当前系统暂不支持钥匙串持久化。".into())
}

#[cfg(not(target_os = "macos"))]
pub fn delete_member_token() -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_keychain_tokens_and_blocks_injection() {
        let valid = "abcdefghijklmnopqrstuvwxyz012345_-ABCDEF";
        assert!(is_safe_keychain_token(valid));
        assert!(!is_safe_keychain_token("too-short"));
        assert!(!is_safe_keychain_token(&format!("{valid}\"bad")));
        assert!(!is_safe_keychain_token(&format!("{valid} space")));
        assert!(!is_safe_keychain_token(&format!("{valid}\\slash")));
        assert!(!is_safe_keychain_token(&format!("{valid}\nnewline")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn formats_stdin_security_command_without_raw_quoting_risk() {
        let tok = "abcdefghijklmnopqrstuvwxyz012345_-ABCDEF";
        let cmd = format_store_command("svc", "acct", tok).unwrap();
        assert_eq!(
            cmd,
            format!("add-generic-password -U -s \"svc\" -a \"acct\" -w \"{tok}\"\n")
        );
        assert!(format_store_command("svc", "acct", &format!("{tok}\"x")).is_err());
    }
}
