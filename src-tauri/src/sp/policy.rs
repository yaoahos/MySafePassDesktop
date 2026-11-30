//! 主密码策略。
//!
//! 三处实现必须语义完全一致（共享同一组测试用例）：
//! Kotlin `core/security/PasswordPolicy.kt`、本文件、前端 `src/security.ts`。
//!
//! **字符集只允许 ASCII 可打印字符（0x21–0x7E），且不含空格**，也不含汉字、全角字母、
//! 兼容汉字、变体选择符。原因不是编码——两端都按 UTF-8 派生，汉字本身能跨端互读；问题出在
//! 输入侧：同一把主密码在不同输入法、不同设备上可能产生肉眼相同但码点不同的字节序列
//! （兼容汉字 U+F900–FAFF 与统一汉字、全角 `Ａ` 与半角 `A`、IVS 变体选择符），
//! 一旦如此，库能建、却再也打不开。限制字符集从根上消除这一类不可恢复的故障。
//!
//! 空格单独禁掉的理由与编码无关，是「看不见」：末尾空格在界面上不可见，复制粘贴时被带入或
//! 被编辑器裁掉都无从察觉；安卓密码键盘多数没有空格键，同一把含空格的密码在手机上根本敲不出来。
//! 这类失败同样表现为「密码明明是对的却打不开」。
//!
//! 已有库中的中文或含空格主密码不受影响：解锁、导入、云端恢复只校验非空，不走本策略。
//!
//! 规则顺序（先报最具体的问题）：
//! 1. 不含空格
//! 2. 只含 ASCII 可打印字符
//! 3. 长度 ≥ 8
//! 4. 不是纯数字
//! 5. 不在弱口令表（leet 变体归一化后比较）
//! 6. 不是周期重复片段
//! 7. 长度 < 12 时，字符类别 ≥ 3

use crate::sp::strength::COMMON_PASSWORDS;

/// 界面上常驻的规则说明，共三行：长度与字符集、短密码的复杂度、全长度适用的禁止项。
/// 第三行特意写明「任意长度」，否则它读起来像第二行的重复：第二行有 12 位豁免，
/// 第三行没有，长密码只有第三行能拦（`Aa1!Aa1!Aa1!`、12 位纯数字都能过第二行）。
/// 三端文案必须逐字一致。
pub const RULE_HINTS: [&str; 3] = [
    "至少 8 位，只用英文字母、数字和符号",
    "不足 12 位需含数字、大写、小写、符号中的 3 类",
    "任意长度均不可为纯数字、常见弱口令或重复片段",
];

pub const MIN_LENGTH: usize = 8;
/// 达到这个长度就豁免类别要求：12 位混合字符的组合空间已经足够，
/// 再强制四类只会逼出 `Aa1!Aa1!Aa1!` 这种满足规则却很弱的写法。
pub const EXEMPT_LENGTH: usize = 12;
pub const MIN_CATEGORIES: usize = 3;

/// 与产品相关、用户最容易顺手写成主密码的词。归一化后比较，所以只写规范形式。
const PRODUCT_WEAK: [&str; 6] = [
    "mysafepass",
    "safepassword",
    "spvpassword",
    "changeme",
    "secret",
    "default",
];

/// `!` 到 `~` 的 ASCII 可打印区间，**不含空格**。汉字、全角字符、emoji 都不在其中。
fn is_allowed(c: char) -> bool {
    ('!'..='~').contains(&c)
}

pub fn is_ascii_printable(password: &str) -> bool {
    password.chars().all(is_allowed)
}

/// 数字 / 小写 / 大写 / 其它（符号）。字符集已排除空格，这里的「其它」只剩符号。
pub fn categories(password: &str) -> usize {
    let (mut lower, mut upper, mut digit, mut other) = (false, false, false, false);
    for c in password.chars() {
        if c.is_ascii_lowercase() {
            lower = true;
        } else if c.is_ascii_uppercase() {
            upper = true;
        } else if c.is_ascii_digit() {
            digit = true;
        } else {
            other = true;
        }
    }
    [lower, upper, digit, other].iter().filter(|x| **x).count()
}

/// 小写 + leet 还原 + 去掉非字母数字，让 `P@ssw0rd` 与 `password` 落到同一个形状。
fn normalize(password: &str) -> String {
    password
        .chars()
        .filter_map(|c| {
            let mapped = match c.to_ascii_lowercase() {
                '0' => 'o',
                '1' => 'i',
                '3' => 'e',
                '4' => 'a',
                '5' => 's',
                '7' => 't',
                '@' => 'a',
                '$' => 's',
                '!' => 'i',
                other => other,
            };
            if mapped.is_ascii_alphanumeric() {
                Some(mapped)
            } else {
                None
            }
        })
        .collect()
}

pub fn is_common(password: &str) -> bool {
    let shape = normalize(password);
    if shape.is_empty() {
        return false;
    }
    if PRODUCT_WEAK.contains(&shape.as_str()) {
        return true;
    }
    COMMON_PASSWORDS.iter().any(|word| normalize(word) == shape)
}

/// 整个口令由更短的片段重复构成，如 `abcabcabc`、`Aa1!Aa1!`。
pub fn is_repeated_pattern(password: &str) -> bool {
    let chars: Vec<char> = password.chars().collect();
    let len = chars.len();
    if len < 2 {
        return false;
    }
    for period in 1..=len / 2 {
        if len.is_multiple_of(period) && (period..len).all(|i| chars[i] == chars[i % period]) {
            return true;
        }
    }
    false
}

/// `Ok(())` 表示可用；`Err(消息)` 直接作为界面提示。
pub fn validate(password: &str) -> Result<(), String> {
    // 空格单独先判，给出比「只允许字母数字符号」更直接的提示。
    if password.contains(' ') {
        return Err("主密码不能包含空格".to_string());
    }
    if !is_ascii_printable(password) {
        return Err("主密码只能包含英文字母、数字和符号".to_string());
    }
    // ASCII 字符的 char 数与字节数相同，长度直接按字符数算。
    let len = password.chars().count();
    if len < MIN_LENGTH {
        return Err(format!("主密码至少 {MIN_LENGTH} 位"));
    }
    if password.chars().all(|c| c.is_ascii_digit()) {
        return Err("主密码不能只用数字".to_string());
    }
    if is_common(password) {
        return Err("主密码过于简单".to_string());
    }
    if is_repeated_pattern(password) {
        return Err("主密码不能由重复片段构成".to_string());
    }
    if len < EXEMPT_LENGTH && categories(password) < MIN_CATEGORIES {
        // 走到这里说明长度不足 12，豁免条件不成立，提示里不再复述豁免规则。
        return Err("主密码需含数字、大写、小写、符号中的 3 类".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 与 Kotlin / TypeScript 两侧逐条对齐的用例表。
    const ACCEPT: [&str; 5] = [
        "Abc123!@",                            // 8 位 4 类
        "Tr0ub4dor&3",                         // 11 位 4 类
        "thequickbrownfoxjumpsoverthelazydog", // 35 位，仅 1 类但达到豁免线
        "aB3!xY7@",                            // 8 位 4 类
        "TheQuickBrownFox2026",                // 20 位，3 类
    ];

    const REJECT: [(&str, &str); 15] = [
        ("Abc123!", "至少 8 位"),
        ("12345678", "不能只用数字"),
        ("123456789012", "不能只用数字"),
        ("password", "过于简单"),
        ("P@ssw0rd", "过于简单"),
        ("aaaaaaaa", "重复片段"),
        ("abcabcabc", "重复片段"),
        ("abcdefgh", "3 类"),
        ("abcdefg1", "3 类"),
        ("我的密码", "英文字母"),
        ("我的密码库主密码", "英文字母"),
        ("密码Abc123", "英文字母"),
        // 含空格一律拒绝：末尾空格看不见，安卓密码键盘也打不出来
        ("correct horse battery staple", "不能包含空格"),
        ("Abc 123!@", "不能包含空格"),
        ("Abc123!@ ", "不能包含空格"),
    ];

    #[test]
    fn accept_cases() {
        for pw in ACCEPT {
            assert!(
                validate(pw).is_ok(),
                "应通过却被拒绝：{pw} → {:?}",
                validate(pw)
            );
        }
    }

    #[test]
    fn reject_cases() {
        for (pw, needle) in REJECT {
            let err = validate(pw).expect_err(&format!("应拒绝却通过：{pw}"));
            assert!(
                err.contains(needle),
                "{pw} 的错误消息不含「{needle}」：{err}"
            );
        }
    }

    /// 全角字母、兼容汉字、emoji 都必须被字符集挡下：它们与半角/统一汉字视觉相同、
    /// 字节不同，是「库能建却打不开」的根源。
    #[test]
    fn rejects_non_ascii_lookalikes() {
        for pw in [
            "Ａbc123!@",        // 全角 A
            "Abc123!@\u{ff21}", // 末尾全角 A
            "Abc123!@😀",
            "Abc123!@\u{3000}", // 全角空格
            "Abc123!@é",
        ] {
            assert!(!is_ascii_printable(pw), "应被判为非 ASCII：{pw}");
            assert!(validate(pw).is_err(), "应被拒绝：{pw}");
        }
    }

    /// 半角空格不在允许区间：末尾空格肉眼不可见，安卓密码键盘也没有空格键。
    #[test]
    fn rejects_spaces() {
        for pw in [
            "Abc 123!@",
            "Abc123!@ ",
            " Abc123!@",
            "correct horse battery staple",
        ] {
            assert!(!is_ascii_printable(pw), "应被判为字符集外：{pw}");
            assert_eq!(validate(pw).unwrap_err(), "主密码不能包含空格");
        }
        // Tab、换行同样不在区间内，走的是字符集那条提示
        assert!(validate("Abc123!@\t").is_err());
    }

    #[test]
    fn categories_are_ascii_based() {
        assert_eq!(categories("abc"), 1);
        assert_eq!(categories("aB1"), 3);
        assert_eq!(categories("aB1!"), 4);
    }

    #[test]
    fn normalize_collapses_leet() {
        assert_eq!(normalize("P@ssw0rd"), "password");
        // 1→i 3→e 4→a 5→s 7→t 全部生效
        assert_eq!(normalize("12345678"), "i2eas6t8");
    }

    #[test]
    fn length_is_plain_character_count() {
        // 不再有汉字折算：8 个 ASCII 字符即达标，7 个不够
        assert!(validate("aB3!xY7").is_err());
        assert!(validate("aB3!xY7@").is_ok());
    }
}
