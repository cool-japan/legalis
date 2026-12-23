//! Numbers written in words or in kanji, as they occur in citations and
//! durations.

/// Parses a Japanese number: ASCII or full-width digits ("709", "７０９"),
/// positional kanji ("二〇二四"), or additive kanji with the units 十 百 千
/// 万 億 ("三百六十五", "千二百", "三万").
pub(crate) fn parse_japanese_number(text: &str) -> Option<u64> {
    if text.is_empty() {
        return None;
    }
    if text.chars().all(|c| digit_value(c).is_some()) {
        let mut value: u64 = 0;
        for c in text.chars() {
            value = value
                .checked_mul(10)?
                .checked_add(u64::from(digit_value(c)?))?;
        }
        return Some(value);
    }
    let mut total: u64 = 0; // completed 万 / 億 groups
    let mut group: u64 = 0; // value below 10 000 in the current group
    let mut current: u64 = 0; // pending digit
    for c in text.chars() {
        if let Some(d) = digit_value(c) {
            current = current.checked_mul(10)?.checked_add(u64::from(d))?;
            continue;
        }
        let small_unit = match c {
            '十' => Some(10u64),
            '百' => Some(100),
            '千' => Some(1000),
            _ => None,
        };
        if let Some(unit) = small_unit {
            let factor = if current == 0 { 1 } else { current };
            group = group.checked_add(factor.checked_mul(unit)?)?;
            current = 0;
            continue;
        }
        let big_unit = match c {
            '万' => Some(10_000u64),
            '億' => Some(100_000_000),
            _ => None,
        };
        if let Some(unit) = big_unit {
            let base = group.checked_add(current)?;
            let factor = if base == 0 { 1 } else { base };
            total = total.checked_add(factor.checked_mul(unit)?)?;
            group = 0;
            current = 0;
            continue;
        }
        return None;
    }
    total.checked_add(group)?.checked_add(current)
}

fn digit_value(c: char) -> Option<u8> {
    match c {
        '0'..='9' => Some(c as u8 - b'0'),
        '０'..='９' => Some((c as u32 - '０' as u32) as u8),
        '〇' => Some(0),
        '一' => Some(1),
        '二' => Some(2),
        '三' => Some(3),
        '四' => Some(4),
        '五' => Some(5),
        '六' => Some(6),
        '七' => Some(7),
        '八' => Some(8),
        '九' => Some(9),
        _ => None,
    }
}

/// Parses an English cardinal below one million written in words
/// ("thirty", "twenty-one", "one hundred eighty", "two thousand five hundred").
pub(crate) fn parse_english_number(text: &str) -> Option<u64> {
    let lower = text.to_lowercase();
    let mut total: u64 = 0;
    let mut current: u64 = 0;
    let mut any = false;
    for word in lower.split([' ', '-', ',']) {
        if word.is_empty() || word == "and" {
            continue;
        }
        any = true;
        match word {
            "hundred" => {
                if current == 0 {
                    return None;
                }
                current = current.checked_mul(100)?;
            }
            "thousand" => {
                if current == 0 {
                    return None;
                }
                total = total.checked_add(current.checked_mul(1000)?)?;
                current = 0;
            }
            _ => current = current.checked_add(small_word(word)?)?,
        }
    }
    if any {
        total.checked_add(current)
    } else {
        None
    }
}

fn small_word(word: &str) -> Option<u64> {
    Some(match word {
        "zero" => 0,
        "one" => 1,
        "two" => 2,
        "three" => 3,
        "four" => 4,
        "five" => 5,
        "six" => 6,
        "seven" => 7,
        "eight" => 8,
        "nine" => 9,
        "ten" => 10,
        "eleven" => 11,
        "twelve" => 12,
        "thirteen" => 13,
        "fourteen" => 14,
        "fifteen" => 15,
        "sixteen" => 16,
        "seventeen" => 17,
        "eighteen" => 18,
        "nineteen" => 19,
        "twenty" => 20,
        "thirty" => 30,
        "forty" => 40,
        "fifty" => 50,
        "sixty" => 60,
        "seventy" => 70,
        "eighty" => 80,
        "ninety" => 90,
        _ => return None,
    })
}

/// The alternation of the English number words, for use in a regex.
pub(crate) const ENGLISH_NUMBER_WORDS: &str = "zero|one|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve|thirteen|fourteen|fifteen|sixteen|seventeen|eighteen|nineteen|twenty|thirty|forty|fifty|sixty|seventy|eighty|ninety|hundred|thousand";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn japanese_numbers() {
        assert_eq!(parse_japanese_number("709"), Some(709));
        assert_eq!(parse_japanese_number("７０９"), Some(709));
        assert_eq!(parse_japanese_number("二〇二四"), Some(2024));
        assert_eq!(parse_japanese_number("三百六十五"), Some(365));
        assert_eq!(parse_japanese_number("十"), Some(10));
        assert_eq!(parse_japanese_number("千二百"), Some(1200));
        assert_eq!(parse_japanese_number("七百九"), Some(709));
        assert_eq!(parse_japanese_number("三万"), Some(30_000));
        assert_eq!(parse_japanese_number("二億五千万"), Some(250_000_000));
        assert_eq!(parse_japanese_number("九十九"), Some(99));
        assert_eq!(parse_japanese_number("abc"), None);
        assert_eq!(parse_japanese_number(""), None);
    }

    #[test]
    fn english_numbers() {
        assert_eq!(parse_english_number("thirty"), Some(30));
        assert_eq!(parse_english_number("twenty-one"), Some(21));
        assert_eq!(parse_english_number("one hundred eighty"), Some(180));
        assert_eq!(
            parse_english_number("two thousand five hundred"),
            Some(2500)
        );
        assert_eq!(parse_english_number("hundred"), None);
        assert_eq!(parse_english_number("banana"), None);
    }
}
