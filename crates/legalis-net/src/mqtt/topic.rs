//! Topic names and topic filters (MQTT 5 section 4.7).

/// Longest topic or filter (a UTF-8 string field).
pub(crate) const MAX_TOPIC: usize = 65_535;

fn common(text: &str, what: &str) -> Result<(), String> {
    if text.is_empty() {
        return Err(format!("an empty {what}"));
    }
    if text.len() > MAX_TOPIC {
        return Err(format!("a {what} longer than {MAX_TOPIC} bytes"));
    }
    if text.chars().any(|c| c == '\u{0}' || c.is_control()) {
        return Err(format!("a {what} with control characters"));
    }
    Ok(())
}

/// Check a topic name for publishing: no wildcards.
pub(crate) fn check_topic(topic: &str) -> Result<(), String> {
    common(topic, "topic name")?;
    if topic.contains(['+', '#']) {
        return Err(format!(
            "wildcards are not allowed in the topic name {topic:?}"
        ));
    }
    Ok(())
}

/// Check a topic filter: `+` occupies a whole level, `#` is the last
/// level; `$share/<group>/<filter>` is a shared subscription.
pub(crate) fn check_filter(filter: &str) -> Result<(), String> {
    common(filter, "topic filter")?;
    let inner = match filter.strip_prefix("$share/") {
        Some(rest) => {
            let (group, inner) = rest
                .split_once('/')
                .ok_or_else(|| format!("a shared subscription without a filter: {filter:?}"))?;
            if group.is_empty() || group.contains(['+', '#']) {
                return Err(format!("an invalid share name in {filter:?}"));
            }
            if inner.is_empty() {
                return Err(format!(
                    "a shared subscription without a filter: {filter:?}"
                ));
            }
            inner
        }
        None => filter,
    };
    let levels: Vec<&str> = inner.split('/').collect();
    for (i, level) in levels.iter().enumerate() {
        if level.contains('#') && (*level != "#" || i + 1 != levels.len()) {
            return Err(format!("'#' must be a whole, last level in {filter:?}"));
        }
        if level.contains('+') && *level != "+" {
            return Err(format!("'+' must be a whole level in {filter:?}"));
        }
    }
    Ok(())
}

/// The filter part of a filter (without `$share/<group>/`).
pub(crate) fn filter_part(filter: &str) -> &str {
    filter
        .strip_prefix("$share/")
        .and_then(|rest| rest.split_once('/').map(|(_, f)| f))
        .unwrap_or(filter)
}

/// Whether `topic` matches `filter`. Topics starting with `$` are not
/// matched by filters starting with a wildcard.
pub(crate) fn matches(filter: &str, topic: &str) -> bool {
    let filter = filter_part(filter);
    if topic.starts_with('$') && (filter.starts_with('+') || filter.starts_with('#')) {
        return false;
    }
    let mut f = filter.split('/');
    let mut t = topic.split('/');
    loop {
        match (f.next(), t.next()) {
            (Some("#"), _) => return true,
            (Some("+"), Some(_)) => {}
            (Some(a), Some(b)) if a == b => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn filters_and_matching() {
        // Examples from MQTT 5 section 4.7.
        assert!(matches("sport/tennis/player1/#", "sport/tennis/player1"));
        assert!(matches(
            "sport/tennis/player1/#",
            "sport/tennis/player1/ranking"
        ));
        assert!(matches("sport/#", "sport"));
        assert!(matches("sport/tennis/+", "sport/tennis/player1"));
        assert!(!matches("sport/tennis/+", "sport/tennis/player1/ranking"));
        assert!(matches("sport/+", "sport/"));
        assert!(!matches("sport/+", "sport"));
        assert!(matches("+/+", "/finance"));
        assert!(matches("/+", "/finance"));
        assert!(!matches("+", "/finance"));
        assert!(!matches("#", "$SYS/broker"));
        assert!(!matches("+/monitor/Clients", "$SYS/monitor/Clients"));
        assert!(matches("$SYS/#", "$SYS/broker"));
        assert!(matches("$share/g/a/+", "a/b"));
        for good in ["#", "+", "a/+/b", "a/#", "+/+", "$share/g/a/#"] {
            assert!(check_filter(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "a/#/b",
            "a#",
            "a/b+",
            "$share/g",
            "$share//a",
            "$share/g+/a",
            "a\u{0}b",
        ] {
            assert!(check_filter(bad).is_err(), "{bad:?}");
        }
        assert!(check_topic("a/b").is_ok());
        for bad in ["", "a/+", "a/#", "a\nb"] {
            assert!(check_topic(bad).is_err(), "{bad:?}");
        }
    }

    proptest! {
        #[test]
        fn arbitrary_text_never_panics(filter in "\\PC{0,20}", topic in "\\PC{0,20}") {
            let _ = check_filter(&filter);
            let _ = check_topic(&topic);
            let _ = matches(&filter, &topic);
        }
    }
}
