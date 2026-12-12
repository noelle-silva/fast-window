use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(crate) fn is_http_url(url: &str) -> bool {
    let u = url.trim();
    let u = u.to_ascii_lowercase();
    u.starts_with("http://") || u.starts_with("https://")
}

pub(crate) fn is_https_url(url: &str) -> bool {
    let u = url.trim();
    let u = u.to_ascii_lowercase();
    u.starts_with("https://")
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn parse_sha256_hex_32(raw: &str) -> Result<[u8; 32], String> {
    let s = raw.trim();
    if s.len() != 64 {
        return Err("sha256 必须为 64 位十六进制字符串".to_string());
    }
    let bytes = s.as_bytes();
    let mut out = [0u8; 32];
    let mut i = 0usize;
    while i < 64 {
        let hi = hex_val(bytes[i]).ok_or_else(|| "sha256 存在非十六进制字符".to_string())?;
        let lo = hex_val(bytes[i + 1]).ok_or_else(|| "sha256 存在非十六进制字符".to_string())?;
        out[i / 2] = (hi << 4) | lo;
        i += 2;
    }
    Ok(out)
}

pub(crate) fn to_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = Vec::<u8>::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize]);
        out.push(HEX[(b & 0x0f) as usize]);
    }
    String::from_utf8(out).unwrap_or_default()
}

pub(crate) fn normalize_zip_name(name: &str) -> String {
    let mut s = name.replace('\\', "/");
    // 前缀可以交替出现（如 `.//a`）：只剥一轮会在结果里留下 `/a`，
    // 破坏「相对路径、无前导斜杠、无 `./`」这条归一化不变量。
    loop {
        let next = s
            .strip_prefix('/')
            .or_else(|| s.strip_prefix("./"))
            .map(str::to_string);
        match next {
            Some(rest) => s = rest,
            None => break,
        }
    }
    s
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_else(|_| Duration::from_millis(0))
        .as_millis() as u64
}

pub(crate) fn rand_u32(seed: u64) -> u32 {
    let mut x = (seed as u32).wrapping_mul(1664525).wrapping_add(1013904223);
    x ^= x << 13;
    x ^= x >> 17;
    x ^ (x << 5)
}

pub(crate) fn portable_base_dir_from_env() -> Option<PathBuf> {
    let Ok(raw) = std::env::var(super::DATA_DIR_ENV) else {
        return None;
    };
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    Some(PathBuf::from(raw))
}

pub(crate) fn is_dir_writable(dir: &Path) -> bool {
    let test = dir.join(".fast-window.write-test");
    match std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&test)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&test);
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod property_tests {
    use super::{is_http_url, is_https_url, normalize_zip_name, parse_sha256_hex_32, to_hex_lower};
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig {
            // 绝不在源码树生成 proptest-regressions/：失败案例只在本条验证会话里复现。
            failure_persistence: None,
            cases: 256,
            ..ProptestConfig::default()
        })]

        #[test]
        fn sha256_hex_round_trips(bytes in any::<[u8; 32]>()) {
            let hex = to_hex_lower(&bytes);
            prop_assert_eq!(hex.len(), 64);
            let parsed = parse_sha256_hex_32(&hex).map_err(TestCaseError::fail)?;
            prop_assert_eq!(parsed, bytes);
            // 大写形式必须解析出同一份字节。
            let parsed_upper = parse_sha256_hex_32(&hex.to_ascii_uppercase())
                .map_err(TestCaseError::fail)?;
            prop_assert_eq!(parsed_upper, bytes);
        }

        #[test]
        fn sha256_accepts_exactly_trimmed_64_hex(raw in ".{0,160}") {
            let expected = {
                let trimmed = raw.trim();
                trimmed.len() == 64 && trimmed.bytes().all(|byte| byte.is_ascii_hexdigit())
            };
            let parsed = parse_sha256_hex_32(&raw);
            prop_assert_eq!(parsed.is_ok(), expected);
            if let Ok(bytes) = parsed {
                prop_assert_eq!(to_hex_lower(&bytes), raw.trim().to_ascii_lowercase());
            }
        }

        #[test]
        fn normalize_zip_name_is_idempotent_and_relative(raw in ".*") {
            let once = normalize_zip_name(&raw);
            prop_assert_eq!(&once, &normalize_zip_name(&once));
            prop_assert!(!once.contains('\\'));
            prop_assert!(!once.starts_with('/'));
            prop_assert!(!once.starts_with("./"));
        }

        #[test]
        fn url_scheme_checks_are_case_and_whitespace_insensitive(path in ".*") {
            let http = format!("http://{path}");
            let https = format!("https://{path}");
            prop_assert!(is_http_url(&http));
            prop_assert!(!is_https_url(&http));
            prop_assert!(is_http_url(&https));
            prop_assert!(is_https_url(&https));

            for text in [http, https] {
                prop_assert!(is_http_url(&text.to_ascii_uppercase()));
                let padded = format!("  {text}\t");
                prop_assert!(is_http_url(&padded));
            }
            // https 是 http 的子集：任何被认成 https 的文本都必须先被认成 http。
            if is_https_url(&path) {
                prop_assert!(is_http_url(&path));
            }
        }
    }

    #[test]
    fn normalize_zip_name_collapses_interleaved_prefixes() {
        // 回归：`.//a` / `./\\a` 曾只剥一轮前缀，留下 `/a`。
        for raw in [".//a", "./\\a", "//a", "/./a", "././a", ".\\/a"] {
            let normalized = normalize_zip_name(raw);
            assert_eq!(normalized, "a", "raw={raw:?}");
            assert_eq!(normalize_zip_name(&normalized), normalized);
        }
    }
}
