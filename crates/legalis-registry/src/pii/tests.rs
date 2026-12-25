use super::*;
use proptest::prelude::*;

fn found(text: &str) -> Vec<(String, String)> {
    PiiDetector::new()
        .scan("S", text)
        .detections
        .into_iter()
        .map(|d| {
            assert_eq!(&text[d.position..d.position + d.length], d.value);
            (type_name(&d.field_type).to_string(), d.value)
        })
        .collect()
}

#[test]
fn every_pattern_compiles() {
    for (name, pattern) in ALL_PATTERNS {
        assert!(pattern.is_some(), "{name}");
    }
}

/// Each line is labelled with everything that must be found in it.
#[test]
fn labelled_corpus() {
    let corpus: &[(&str, &[(&str, &str)])] = &[
        (
            "Contact john.doe@example.com.",
            &[("email", "john.doe@example.com")],
        ),
        (
            "a@b.co,'c.d+x@mail.example.org'",
            &[("email", "a@b.co"), ("email", "c.d+x@mail.example.org")],
        ),
        (
            "連絡先はtaro@example.jpまで",
            &[("email", "taro@example.jp")],
        ),
        ("Call 555-123-4567 now", &[("phone_number", "555-123-4567")]),
        (
            "(212) 555-0100 or 1-800-555-0199",
            &[
                ("phone_number", "(212) 555-0100"),
                ("phone_number", "1-800-555-0199"),
            ],
        ),
        ("tel: 5551234567", &[("phone_number", "5551234567")]),
        ("+44 20 7946 0958", &[("phone_number", "+44 20 7946 0958")]),
        ("+81-3-1234-5678", &[("phone_number", "+81-3-1234-5678")]),
        (
            "電話03-1234-5678、携帯090-1234-5678",
            &[
                ("phone_number", "03-1234-5678"),
                ("phone_number", "090-1234-5678"),
            ],
        ),
        (
            "電話０３（１２３４）５６７８です",
            &[("phone_number", "０３（１２３４）５６７８")],
        ),
        ("host 192.168.0.254, up", &[("ip_address", "192.168.0.254")]),
        (
            "from 2001:db8::8a2e:370:7334.",
            &[("ip_address", "2001:db8::8a2e:370:7334")],
        ),
        ("SSN 123-45-6789 on file", &[("national_id", "123-45-6789")]),
        ("ssn: 123456789", &[("national_id", "123456789")]),
        (
            "個人番号：１２３４５６７８９０１８",
            &[("national_id", "１２３４５６７８９０１８")],
        ),
        ("1234-5678-9018", &[("national_id", "1234-5678-9018")]),
        (
            "card 4111 1111 1111 1111 12/27",
            &[("credit_card", "4111 1111 1111 1111")],
        ),
        (
            "5 4111-1111-1111-1111",
            &[("credit_card", "4111-1111-1111-1111")],
        ),
        ("378282246310005", &[("credit_card", "378282246310005")]),
        (
            "Date of birth: 1980-02-29",
            &[("date_of_birth", "1980-02-29")],
        ),
        (
            "She was born on 2 April 1975.",
            &[("date_of_birth", "2 April 1975")],
        ),
        ("DOB 12/31/1999", &[("date_of_birth", "12/31/1999")]),
        (
            "生年月日 昭和50年4月1日",
            &[("date_of_birth", "昭和50年4月1日")],
        ),
        (
            "平成元年1月8日生まれの原告",
            &[("date_of_birth", "平成元年1月8日")],
        ),
        // Ordinary statute text and look-alikes: nothing.
        ("Persons born on or after 2 April 2005 qualify", &[]),
        ("昭和30年4月1日以前に生まれた者", &[]),
        ("Section 1.2.3.4 and version 10.0.0.1 apply", &[]),
        ("300.1.1.1 and 1.2.3 and 1.2.3.4.5", &[]),
        ("in force from 2024-04-01 to 2025-03-31", &[]),
        ("Act No. 1234567890 of 2020, 12,345,678 yen", &[]),
        (
            "000-12-3456 666-12-3456 900-12-3456 123-00-4567 123-45-0000",
            &[],
        ),
        ("My Number 123456789012", &[]),
        ("4111 1111 1111 1112", &[]),
        ("550e8400-e29b-41d4-a716-446655440000", &[]),
        ("AB-555-123-4567 and ISBN 978-3-16-148410-0", &[]),
        ("user@localhost, @handle, a@b, x@y.1", &[]),
        ("born 1980-13-45", &[]),
        ("at 12:34:56 in module a::b", &[]),
        ("第10条第2項", &[]),
    ];
    for (text, expected) in corpus {
        let expected: Vec<(String, String)> = expected
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        assert_eq!(found(text), expected, "{text}");
    }
}

/// Check digits computed with an independent Python model.
#[test]
fn check_digits() {
    for number in ["123456789018", "987654321093", "111111111118"] {
        let d = digits(number);
        assert!(is_my_number(&d), "{number}");
        for wrong in (0..10).filter(|x| *x != d[11]) {
            let mut other = d.clone();
            other[11] = wrong;
            assert!(!is_my_number(&other));
        }
    }
    assert!(is_card(&digits("5555555555554444")));
    assert!(!is_card(&digits("4111111111111112")));
    // Luhn-valid without an issuer prefix.
    assert!(luhn(&digits("0000000000000000")) && !is_card(&digits("0000000000000000")));
}

#[test]
fn names_and_addresses_are_documented_as_not_detected() {
    assert!(found("Taro Yamada, 1-2-3 Kasumigaseki, Chiyoda-ku").is_empty());
}

fn keyed(byte: u8) -> PiiDetector {
    PiiDetector::new()
        .with_masking_strategy(MaskingStrategy::Hash)
        .with_pseudonym_key(SecretBytes::from_vec(vec![byte; 32]))
        .expect("key")
}

#[test]
fn hash_masking_is_a_keyed_pseudonym() {
    let text = "mail alice@example.com or bobby@example.com, again alice@example.com";
    let detector = keyed(0x42);
    let masked = detector
        .try_mask(text, &detector.scan("S", text))
        .expect("mask");
    // HMAC-SHA-256 computed with Python's hmac.
    let alice = "[HASH:5e7b198f6223e64c576dc4defb4cb456]";
    assert_eq!(masked.matches(alice).count(), 2);
    assert_eq!(masked.matches("[HASH:").count(), 3);
    assert!(!masked.contains('@'));
    // Another key gives other tokens.
    let other = keyed(0x43);
    assert!(!other.mask(text, &other.scan("S", text)).contains(alice));
}

#[test]
fn hash_masking_without_a_key_makes_no_hash() {
    let detector = PiiDetector::new().with_masking_strategy(MaskingStrategy::Hash);
    let text = "mail alice@example.com";
    let scan = detector.scan("S", text);
    let err = detector.try_mask(text, &scan).expect_err("no key");
    assert!(err.is_not_configured(), "{err}");
    assert_eq!(detector.mask(text, &scan), "mail [EMAIL]");
    assert!(matches!(
        PiiDetector::new().with_pseudonym_key(SecretBytes::from_vec(vec![1; 31])),
        Err(ServiceError::InvalidInput(_))
    ));
    assert!(!format!("{:?}", keyed(0x42)).contains("66, 66"));
}

#[test]
fn a_scan_of_another_text_never_leaves_the_value() {
    let detector = PiiDetector::new();
    let scan = detector.scan("S", "x alice@example.com");
    let moved = "日本 alice@example.com";
    assert_eq!(detector.mask(moved, &scan), "日本 [REDACTED]");
    assert!(matches!(
        detector.try_mask(moved, &scan),
        Err(ServiceError::InvalidInput(_))
    ));
    // Overlapping detections made by hand are masked as one.
    let twice = PiiScanResult::new(
        "S".into(),
        vec![
            PiiDetection::new(PiiFieldType::Email, "a@b.co".into(), 0, 0.9),
            PiiDetection::new(PiiFieldType::Name, "b.co!".into(), 2, 0.9),
        ],
    );
    assert_eq!(detector.mask("a@b.co! ok", &twice), "[REDACTED] ok");
}

#[test]
fn strategies_on_multibyte_values() {
    let text = "電話０３（１２３４）５６７８です";
    let mask = |s| {
        let d = PiiDetector::new().with_masking_strategy(s);
        d.mask(text, &d.scan("S", text))
    };
    assert_eq!(mask(MaskingStrategy::Asterisks), "電話********です");
    assert_eq!(mask(MaskingStrategy::TypeMarker), "電話[PHONENUMBER]です");
    assert_eq!(mask(MaskingStrategy::Partial), "電話０**********８です");
}

#[test]
fn a_long_text_is_scanned_in_reasonable_steps() {
    let text = "4111 ".repeat(20_000) + "a@b.co " + &"1:".repeat(20_000);
    assert!(found(&text).iter().any(|(k, _)| k == "email"));
}

#[test]
fn auto_traits_are_kept() {
    fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe + Clone>() {}
    check::<PiiDetector>();
}

proptest! {
    /// No input panics; detections are ordered, disjoint slices of the text;
    /// masking keeps exactly the text between the confident ones.
    #[test]
    fn scan_and_mask_hold_on_any_text(
        parts in proptest::collection::vec(prop_oneof![
            any::<String>(),
            "[0-9０-９ .:@()+年月日-]{0,30}",
            Just("john@example.com".to_string()),
            Just("090-1234-5678".to_string()),
            Just("生年月日".to_string()),
        ], 0..8),
    ) {
        let text = parts.concat();
        let detector = PiiDetector::new();
        let scan = detector.scan("S", &text);
        let mut end = 0;
        for d in &scan.detections {
            prop_assert!(d.position >= end);
            end = d.position + d.length;
            prop_assert_eq!(text.get(d.position..end), Some(d.value.as_str()));
        }
        let mut expected = String::new();
        let mut done = 0;
        for d in scan.detections.iter().filter(|d| d.is_confident(0.7)) {
            expected.push_str(&text[done..d.position]);
            expected.push_str("[REDACTED]");
            done = d.position + d.length;
        }
        expected.push_str(&text[done..]);
        prop_assert_eq!(detector.try_mask(&text, &scan).ok(), Some(expected.clone()));
        prop_assert_eq!(detector.mask(&text, &scan), expected);
    }
}
