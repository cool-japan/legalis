//! The few XML documents the facade reads itself: S3 `ListBucketResult`
//! (ListObjectsV2) and the `Error` document of S3 and Azure; Azure's
//! `EnumerationResults` reuses the element helpers. Parsing is strict about what it needs and
//! fails instead of guessing.

/// Decode the five predefined entities and numeric character references.
pub(crate) fn unescape(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let semi = after.find(';')?;
        let entity = &after[..semi];
        let decoded = match entity {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let number = entity.strip_prefix('#')?;
                let code = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => number.parse().ok()?,
                };
                char::from_u32(code)?
            }
        };
        out.push(decoded);
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// The text of every `<tag>...</tag>` element directly or indirectly
/// inside `xml`, in document order (no nested element of the same name).
pub(crate) fn elements<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut found = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        let body = &rest[start + open.len()..];
        match body.find(&close) {
            Some(end) => {
                found.push(&body[..end]);
                rest = &body[end + close.len()..];
            }
            None => break,
        }
    }
    found
}

/// One page of a ListObjectsV2 answer.
#[cfg(any(feature = "blob-s3", test))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ListPage {
    pub(crate) keys: Vec<String>,
    pub(crate) next_token: Option<String>,
}

/// Parse a `ListBucketResult`.
#[cfg(any(feature = "blob-s3", test))]
pub(crate) fn parse_list(xml: &str) -> Result<ListPage, String> {
    if elements(xml, "ListBucketResult").len() != 1 {
        return Err("not a ListBucketResult document".to_string());
    }
    let truncated = match elements(xml, "IsTruncated").as_slice() {
        [value] => match value.trim() {
            "true" => true,
            "false" => false,
            other => return Err(format!("IsTruncated is {other:?}")),
        },
        _ => return Err("IsTruncated missing".to_string()),
    };
    let keys = elements(xml, "Contents")
        .into_iter()
        .map(|contents| match elements(contents, "Key").as_slice() {
            [key] => unescape(key).ok_or_else(|| "bad entity in Key".to_string()),
            _ => Err("a Contents element without one Key".to_string()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let next_token = if truncated {
        match elements(xml, "NextContinuationToken").as_slice() {
            [token] if !token.is_empty() => {
                Some(unescape(token).ok_or_else(|| "bad entity in token".to_string())?)
            }
            _ => return Err("truncated listing without NextContinuationToken".to_string()),
        }
    } else {
        None
    };
    Ok(ListPage { keys, next_token })
}

/// The `<Code>` of an S3 `Error` document.
pub(crate) fn error_code(xml: &str) -> Option<String> {
    elements(xml, "Error")
        .first()
        .and_then(|error| elements(error, "Code").first().copied())
        .and_then(unescape)
        .map(|code| code.chars().take(64).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_pages_and_errors() {
        let page = parse_list(
            "<?xml version=\"1.0\"?><ListBucketResult><IsTruncated>true</IsTruncated>\
             <Contents><Key>a&amp;b</Key><Size>1</Size></Contents>\
             <Contents><Key>c</Key></Contents>\
             <NextContinuationToken>t1</NextContinuationToken></ListBucketResult>",
        );
        assert_eq!(
            page,
            Ok(ListPage {
                keys: vec!["a&b".into(), "c".into()],
                next_token: Some("t1".into())
            })
        );
        assert!(
            parse_list("<ListBucketResult><IsTruncated>true</IsTruncated></ListBucketResult>")
                .is_err()
        );
        assert!(parse_list("garbage").is_err());
        assert_eq!(
            error_code("<Error><Code>NoSuchKey</Code><Message>m</Message></Error>").as_deref(),
            Some("NoSuchKey")
        );
        assert_eq!(unescape("&#x41;&#66;&lt;").as_deref(), Some("AB<"));
        assert_eq!(unescape("&bogus;"), None);
    }
}
