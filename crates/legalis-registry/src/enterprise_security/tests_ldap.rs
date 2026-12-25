//! [`LdapClient`] against legalis-net's in-process mock directory (TLS with
//! a test PKI on 127.0.0.1).

use legalis_net::test_util::ldap::{DirectoryEntry, MockLdapServer};

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PEOPLE: &str = "ou=people,dc=example,dc=org";

fn directory() -> Result<MockLdapServer, Box<dyn std::error::Error>> {
    Ok(MockLdapServer::builder()
        .entry(DirectoryEntry::new("cn=svc,dc=example,dc=org").password("svc-secret"))
        .entry(
            DirectoryEntry::new("uid=bob,ou=people,dc=example,dc=org")
                .attribute("objectClass", ["person"])
                .attribute("uid", ["bob"])
                .attribute("mail", ["bob@example.org"])
                .attribute("displayName", ["Bob Builder"])
                .attribute("memberOf", ["cn=staff,ou=groups,dc=example,dc=org"])
                .password("hunter2"),
        )
        .entry(
            DirectoryEntry::new("uid=carol,ou=people,dc=example,dc=org")
                .attribute("objectClass", ["person"])
                .attribute("uid", ["carol"])
                .password("pw-carol"),
        )
        .entry(
            DirectoryEntry::new("cn=editors,ou=groups,dc=example,dc=org")
                .attribute("cn", ["editors"])
                .attribute("member", ["uid=bob,ou=people,dc=example,dc=org"]),
        )
        .start()?)
}

fn config(server: &MockLdapServer, base: &str) -> LdapConfig {
    LdapConfig::new(
        format!("ldap://localhost:{}", server.port()),
        base.to_string(),
    )
    .with_bind_credentials("cn=svc,dc=example,dc=org".into(), "svc-secret".into())
    .with_timeout(10)
}

fn client(server: &MockLdapServer, config: LdapConfig) -> LdapClient {
    LdapClient::new(config).with_tls_options(server.tls_options())
}

#[test]
fn a_right_password_logs_in_over_start_tls() -> TestResult {
    let server = directory()?;
    let mut cfg = config(&server, PEOPLE);
    cfg.group_search_filter = Some("(member={user_dn})".into());
    cfg.base_dn = "dc=example,dc=org".into();
    let ldap = client(&server, cfg);
    let user = ldap.try_authenticate("bob", "hunter2")?;
    assert_eq!(user.dn, "uid=bob,ou=people,dc=example,dc=org");
    assert_eq!(user.username, "bob");
    assert_eq!(user.email.as_deref(), Some("bob@example.org"));
    assert_eq!(user.display_name.as_deref(), Some("Bob Builder"));
    assert_eq!(user.groups, ["editors"]);
    assert!(user.is_member_of("editors"));
    assert!(
        !user.is_member_of("users"),
        "0.1.6 answered [\"users\"] for anyone"
    );
    // The user's own bind happened, over TLS.
    assert!(
        server
            .binds()
            .iter()
            .any(|b| b.dn() == "uid=bob,ou=people,dc=example,dc=org"
                && b.tls()
                && b.result_code() == 0)
    );
    Ok(())
}

#[test]
fn wrong_passwords_and_unknown_users_are_refused() -> TestResult {
    let server = directory()?;
    let ldap = client(&server, config(&server, PEOPLE));
    let wrong = ldap.try_authenticate("bob", "guess");
    let Err(crate::ServiceError::Network(err)) = wrong else {
        return Err(format!("expected a directory refusal, got {wrong:?}").into());
    };
    assert!(err.as_ldap().is_some_and(|e| e.is_invalid_credentials()));
    assert!(ldap.authenticate("nobody", "pw").is_err());
    // 0.1.6 accepted any non-empty password without contacting anything.
    assert!(ldap.authenticate("carol", "hunter2").is_err());
    Ok(())
}

#[test]
fn an_empty_password_is_refused_before_anything_is_sent() -> TestResult {
    let server = directory()?;
    let ldap = client(&server, config(&server, PEOPLE));
    let before = server.binds().len();
    assert!(ldap.authenticate("bob", "").is_err());
    assert_eq!(server.binds().len(), before);
    assert_eq!(server.connections(), 0);
    Ok(())
}

#[test]
fn filter_metacharacters_in_names_match_literally() -> TestResult {
    let server = directory()?;
    let ldap = client(&server, config(&server, PEOPLE));
    // An unescaped `*` would match bob (or carol) and log in as them.
    for hostile in ["*", "b*", "*)(uid=*", "bob)(|(uid=*"] {
        assert_eq!(
            ldap.try_search_user(hostile)?.map(|u| u.dn),
            None,
            "{hostile}"
        );
        assert!(
            ldap.try_authenticate(hostile, "hunter2").is_err(),
            "{hostile}"
        );
    }
    let filters: Vec<String> = server
        .searches()
        .iter()
        .map(|s| s.filter().to_string())
        .collect();
    assert!(filters.iter().any(|f| f.contains("\\2a")), "{filters:?}");
    Ok(())
}

#[test]
fn search_user_reads_the_directory() -> TestResult {
    let server = directory()?;
    let mut cfg = config(&server, PEOPLE);
    cfg.group_search_filter = None;
    let ldap = client(&server, cfg);
    let bob = ldap.search_user("bob")?.ok_or("bob exists")?;
    assert_eq!(bob.email.as_deref(), Some("bob@example.org"));
    assert_eq!(bob.groups, ["cn=staff,ou=groups,dc=example,dc=org"]);
    assert_eq!(bob.attributes.get("uid").map(String::as_str), Some("bob"));
    // 0.1.6 fabricated a user for any name.
    assert!(ldap.search_user("mallory")?.is_none());
    assert!(ldap.search_user("").is_err());
    Ok(())
}

#[test]
fn get_user_groups_by_filter_and_by_member_of() -> TestResult {
    let server = directory()?;
    let mut by_filter = config(&server, "dc=example,dc=org");
    by_filter.group_search_filter = Some("(member={user_dn})".into());
    let ldap = client(&server, by_filter);
    assert_eq!(
        ldap.get_user_groups("uid=bob,ou=people,dc=example,dc=org")?,
        ["editors"]
    );
    assert!(
        ldap.get_user_groups("uid=carol,ou=people,dc=example,dc=org")?
            .is_empty()
    );

    let mut by_attribute = config(&server, PEOPLE);
    by_attribute.group_search_filter = None;
    let ldap = client(&server, by_attribute);
    assert_eq!(
        ldap.get_user_groups("uid=bob,ou=people,dc=example,dc=org")?,
        ["cn=staff,ou=groups,dc=example,dc=org"]
    );
    assert!(
        ldap.get_user_groups("uid=ghost,ou=people,dc=example,dc=org")
            .is_err()
    );
    assert!(ldap.get_user_groups("").is_err());
    Ok(())
}

#[test]
fn clear_text_needs_an_explicit_opt_in() -> TestResult {
    let server = directory()?;
    let plain = config(&server, PEOPLE).without_tls();
    let refused = LdapClient::new(plain.clone());
    assert!(refused.authenticate("bob", "hunter2").is_err());
    assert!(
        server.binds().is_empty(),
        "no password left the process without TLS"
    );
    let allowed = LdapClient::new(plain).allow_cleartext_bind(true);
    assert!(allowed.authenticate("bob", "hunter2").is_ok());
    Ok(())
}

#[test]
fn an_untrusted_certificate_is_refused() -> TestResult {
    let server = directory()?;
    // Default trust (Mozilla roots) does not include the test CA.
    let ldap = LdapClient::new(config(&server, PEOPLE));
    assert!(ldap.authenticate("bob", "hunter2").is_err());
    assert!(server.binds().is_empty());
    Ok(())
}

#[test]
fn configuration_errors_are_typed() {
    let missing = LdapClient::new(LdapConfig::new(String::new(), "dc=x".into()));
    assert!(
        missing
            .try_authenticate("u", "p")
            .is_err_and(|e| e.is_not_configured())
    );
    let no_base = LdapClient::new(LdapConfig::new("ldap://localhost".into(), String::new()));
    assert!(
        no_base
            .try_search_user("u")
            .is_err_and(|e| e.is_not_configured())
    );
    let mut half = LdapConfig::new("ldap://localhost".into(), "dc=x".into());
    half.bind_dn = Some("cn=svc".into());
    assert!(
        LdapClient::new(half)
            .try_search_user("u")
            .is_err_and(|e| e.is_not_configured())
    );
    let no_placeholder = LdapConfig::new("ldap://localhost".into(), "dc=x".into())
        .with_user_filter("(uid=fixed)".into());
    assert!(
        LdapClient::new(no_placeholder)
            .try_search_user("u")
            .is_err()
    );
    let conflicting = LdapConfig::new("ldaps://localhost".into(), "dc=x".into()).without_tls();
    assert!(LdapClient::new(conflicting).try_search_user("u").is_err());
    let config = LdapConfig::new("ldap://localhost".into(), "dc=x".into())
        .with_bind_credentials("cn=svc".into(), "s3cret-value".into());
    assert!(!format!("{config:?}").contains("s3cret-value"));
}

#[tokio::test]
async fn async_variants_work_inside_a_runtime() -> TestResult {
    let server = directory()?;
    let ldap = client(&server, config(&server, PEOPLE));
    let user = ldap.authenticate_async("bob", "hunter2").await?;
    assert_eq!(user.dn, "uid=bob,ou=people,dc=example,dc=org");
    // The blocking variant is safe inside a runtime too.
    assert!(ldap.search_user("carol")?.is_some());
    Ok(())
}
