use super::*;

#[test]
fn test_case_creation() {
    let case = Case::new(
        "Palsgraf v. Long Island R.R., 248 N.Y. 339 (1928)",
        "Palsgraf v. Long Island",
        1928,
        Court::Appellate,
        "US-NY",
    )
    .with_facts("Plaintiff injured by explosion on train platform")
    .with_holding("No liability - unforeseeable plaintiff");

    assert_eq!(case.year, 1928);
    assert_eq!(case.court, Court::Appellate);
    assert!(!case.overruled);
}

#[test]
fn test_court_hierarchy() {
    assert!(Court::Supreme.level() > Court::Appellate.level());
    assert!(Court::Appellate.level() > Court::Trial.level());
}

#[test]
fn test_precedent_weight_same_jurisdiction() {
    let supreme_case = Case::new("Test v. Case", "Test", 2020, Court::Supreme, "US-NY");

    // Supreme court case is binding on trial court in same jurisdiction
    assert_eq!(
        supreme_case.precedent_weight("US-NY", &Court::Trial),
        PrecedentWeight::Binding
    );

    // Same level is strongly persuasive
    assert_eq!(
        supreme_case.precedent_weight("US-NY", &Court::Supreme),
        PrecedentWeight::StronglyPersuasive
    );
}

#[test]
fn test_precedent_weight_different_jurisdiction() {
    let ny_case = Case::new("Test v. Case", "Test", 2020, Court::Supreme, "US-NY");

    // Different US state is persuasive
    assert_eq!(
        ny_case.precedent_weight("US-CA", &Court::Trial),
        PrecedentWeight::Persuasive
    );

    // Different country is also persuasive
    assert_eq!(
        ny_case.precedent_weight("UK", &Court::Trial),
        PrecedentWeight::Persuasive
    );
}

#[test]
fn test_damage_types() {
    let comp = DamageType::Compensatory {
        economic: 10000,
        noneconomic: 5000,
    };
    assert_eq!(comp.total(), 15000);

    let pun = DamageType::Punitive {
        amount: 100000,
        rationale: "Gross negligence".to_string(),
    };
    assert_eq!(pun.total(), 100000);
}

#[test]
fn test_case_database() {
    let mut db = CaseDatabase::new();

    let case = Case::new(
        "Donoghue v Stevenson [1932] AC 562",
        "Donoghue v Stevenson",
        1932,
        Court::Supreme,
        "UK",
    );
    let case_id = case.id;

    db.add_case(case);

    assert!(db.get_case(&case_id).is_some());
    assert_eq!(db.cases_by_jurisdiction("UK").len(), 1);
}

#[test]
fn test_court_display() {
    assert_eq!(Court::Supreme.to_string(), "Supreme Court");
    assert_eq!(Court::Appellate.to_string(), "Court of Appeals");
    assert_eq!(Court::Trial.to_string(), "Trial Court");
    assert_eq!(Court::Specialized.to_string(), "Specialized Court");
}

#[test]
fn test_precedent_weight_display() {
    assert_eq!(PrecedentWeight::Binding.to_string(), "Binding");
    assert_eq!(
        PrecedentWeight::StronglyPersuasive.to_string(),
        "Strongly Persuasive"
    );
    assert_eq!(PrecedentWeight::Persuasive.to_string(), "Persuasive");
    assert_eq!(PrecedentWeight::Distinguished.to_string(), "Distinguished");
}

#[test]
fn test_precedent_application_display() {
    assert_eq!(PrecedentApplication::Followed.to_string(), "Followed");
    assert_eq!(
        PrecedentApplication::Distinguished.to_string(),
        "Distinguished"
    );
    assert_eq!(PrecedentApplication::Overruled.to_string(), "Overruled");
    assert_eq!(PrecedentApplication::Affirmed.to_string(), "Affirmed");
    assert_eq!(PrecedentApplication::Limited.to_string(), "Limited");
}

#[test]
fn test_damage_type_display() {
    let comp = DamageType::Compensatory {
        economic: 10000,
        noneconomic: 5000,
    };
    assert_eq!(
        comp.to_string(),
        "Compensatory Damages: $15000 (economic: $10000, non-economic: $5000)"
    );

    let nom = DamageType::Nominal(100);
    assert_eq!(nom.to_string(), "Nominal Damages: $100");

    let pun = DamageType::Punitive {
        amount: 100000,
        rationale: "Gross negligence".to_string(),
    };
    assert_eq!(
        pun.to_string(),
        "Punitive Damages: $100000 (Gross negligence)"
    );
}

#[test]
fn test_precedent_weight_ordering() {
    assert!(PrecedentWeight::Binding < PrecedentWeight::StronglyPersuasive);
    assert!(PrecedentWeight::StronglyPersuasive < PrecedentWeight::Persuasive);
    assert!(PrecedentWeight::Persuasive < PrecedentWeight::Distinguished);
}

#[test]
fn test_precedent_application_ordering() {
    assert!(PrecedentApplication::Followed < PrecedentApplication::Distinguished);
    assert!(PrecedentApplication::Distinguished < PrecedentApplication::Overruled);
}

#[test]
fn test_case_database_iterators() {
    let mut db = CaseDatabase::new();
    assert!(db.is_empty());
    assert_eq!(db.len(), 0);

    let case1 = Case::new("Case 1", "Case1", 2020, Court::Supreme, "US-NY");
    let case2 = Case::new("Case 2", "Case2", 2021, Court::Appellate, "US-CA");
    let case3 = Case::new("Case 3", "Case3", 2020, Court::Trial, "US-NY");

    db.add_case(case1.clone());
    db.add_case(case2.clone());
    db.add_case(case3.clone());

    assert_eq!(db.len(), 3);
    assert!(!db.is_empty());

    let all = db.all_cases();
    assert_eq!(all.len(), 3);

    let count = db.iter().count();
    assert_eq!(count, 3);
}

#[test]
fn test_case_database_queries() {
    let mut db = CaseDatabase::new();

    let case1 = Case::new("Case 1", "Case1", 2020, Court::Supreme, "US-NY");
    let case2 = Case::new("Case 2", "Case2", 2021, Court::Appellate, "US-CA");
    let case3 = Case::new("Case 3", "Case3", 2022, Court::Supreme, "US-NY");

    db.add_case(case1.clone());
    db.add_case(case2.clone());
    db.add_case(case3.clone());

    // Test year range query
    let cases_2020_2021 = db.cases_by_year_range(2020, 2021);
    assert_eq!(cases_2020_2021.len(), 2);

    // Test court query
    let supreme_cases = db.cases_by_court(&Court::Supreme);
    assert_eq!(supreme_cases.len(), 2);

    // Test jurisdiction query
    let ny_cases = db.cases_by_jurisdiction("US-NY");
    assert_eq!(ny_cases.len(), 2);
}

#[test]
fn test_case_database_citing() {
    let mut db = CaseDatabase::new();

    let case1 = Case::new("Case 1", "Case1", 2020, Court::Supreme, "US-NY");
    let case1_id = case1.id;

    let mut case2 = Case::new("Case 2", "Case2", 2021, Court::Appellate, "US-CA");
    case2.cited_cases.push(case1_id);

    db.add_case(case1);
    db.add_case(case2);

    let citing = db.cases_citing(&case1_id);
    assert_eq!(citing.len(), 1);
    assert_eq!(citing[0].short_name, "Case2");
}

#[test]
fn test_query_builder_jurisdiction() {
    let mut db = CaseDatabase::new();

    let case1 = Case::new("Case 1", "Case1", 2020, Court::Supreme, "US-NY");
    let case2 = Case::new("Case 2", "Case2", 2021, Court::Appellate, "US-CA");
    let case3 = Case::new("Case 3", "Case3", 2022, Court::Supreme, "US-NY");

    db.add_case(case1);
    db.add_case(case2);
    db.add_case(case3);

    let query_ny = db.query().jurisdiction("US-NY");
    let ny_cases = query_ny.execute();
    assert_eq!(ny_cases.len(), 2);

    let query_ca = db.query().jurisdiction("US-CA");
    let ca_cases = query_ca.execute();
    assert_eq!(ca_cases.len(), 1);
}

#[test]
fn test_query_builder_year_range() {
    let mut db = CaseDatabase::new();

    let case1 = Case::new("Case 1", "Case1", 2020, Court::Supreme, "US");
    let case2 = Case::new("Case 2", "Case2", 2021, Court::Appellate, "US");
    let case3 = Case::new("Case 3", "Case3", 2022, Court::Supreme, "US");

    db.add_case(case1);
    db.add_case(case2);
    db.add_case(case3);

    let query_2020_2021 = db.query().year_range(2020, 2021);
    let cases_2020_2021 = query_2020_2021.execute();
    assert_eq!(cases_2020_2021.len(), 2);

    let query_from_2021 = db.query().year_min(2021);
    let cases_from_2021 = query_from_2021.execute();
    assert_eq!(cases_from_2021.len(), 2);

    let query_until_2021 = db.query().year_max(2021);
    let cases_until_2021 = query_until_2021.execute();
    assert_eq!(cases_until_2021.len(), 2);
}

#[test]
fn test_query_builder_chaining() {
    let mut db = CaseDatabase::new();

    let case1 = Case::new("Case 1", "Case1", 2020, Court::Supreme, "US-NY")
        .with_date(NaiveDate::from_ymd_opt(2020, 5, 15).unwrap());
    let case2 = Case::new("Case 2", "Case2", 2021, Court::Appellate, "US-CA")
        .with_date(NaiveDate::from_ymd_opt(2021, 3, 10).unwrap());
    let case3 = Case::new("Case 3", "Case3", 2020, Court::Supreme, "US-NY")
        .with_date(NaiveDate::from_ymd_opt(2020, 8, 22).unwrap());

    db.add_case(case1);
    db.add_case(case2);
    db.add_case(case3);

    // Chain multiple filters
    let query = db
        .query()
        .jurisdiction("US-NY")
        .court(&Court::Supreme)
        .year_range(2020, 2021);
    let results = query.execute();

    assert_eq!(results.len(), 2);
}

#[test]
fn test_query_builder_not_overruled() {
    let mut db = CaseDatabase::new();

    let mut case1 = Case::new("Case 1", "Case1", 2020, Court::Supreme, "US");
    case1.overruled = true;

    let case2 = Case::new("Case 2", "Case2", 2021, Court::Appellate, "US");

    db.add_case(case1);
    db.add_case(case2);

    let query = db.query().not_overruled();
    let good_law = query.execute();
    assert_eq!(good_law.len(), 1);
    assert_eq!(good_law[0].short_name, "Case2");
}

#[test]
fn test_query_builder_with_rule() {
    let mut db = CaseDatabase::new();

    let mut case1 = Case::new("Case 1", "Case1", 2020, Court::Supreme, "US");
    case1.rule = Some(CaseRule {
        name: "Test Rule".to_string(),
        conditions: vec![],
        effect: Effect::grant("Test effect"),
        exceptions: vec![],
    });

    let case2 = Case::new("Case 2", "Case2", 2021, Court::Appellate, "US");

    db.add_case(case1);
    db.add_case(case2);

    let query = db.query().with_rule();
    let with_rules = query.execute();
    assert_eq!(with_rules.len(), 1);
    assert_eq!(with_rules[0].short_name, "Case1");
}

#[test]
fn test_query_builder_count_and_first() {
    let mut db = CaseDatabase::new();

    let case1 = Case::new("Case 1", "Case1", 2020, Court::Supreme, "US");
    let case2 = Case::new("Case 2", "Case2", 2021, Court::Appellate, "US");

    db.add_case(case1);
    db.add_case(case2);

    let query = db.query().jurisdiction("US");

    assert_eq!(query.count(), 2);

    let first = query.first();
    assert!(first.is_some());
    assert!(first.unwrap().jurisdiction == "US");
}

#[test]
fn test_query_builder_date_range() {
    let mut db = CaseDatabase::new();

    let case1 = Case::new("Case 1", "Case1", 2020, Court::Supreme, "US")
        .with_date(NaiveDate::from_ymd_opt(2020, 5, 15).unwrap());
    let case2 = Case::new("Case 2", "Case2", 2021, Court::Appellate, "US")
        .with_date(NaiveDate::from_ymd_opt(2021, 3, 10).unwrap());
    let case3 = Case::new("Case 3", "Case3", 2022, Court::Supreme, "US")
        .with_date(NaiveDate::from_ymd_opt(2022, 8, 22).unwrap());

    db.add_case(case1);
    db.add_case(case2);
    db.add_case(case3);

    let start = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();
    let end = NaiveDate::from_ymd_opt(2021, 12, 31).unwrap();

    let query = db.query().date_range(start, end);
    let results = query.execute();
    assert_eq!(results.len(), 2);
}

fn db_with(holdings: &[(&str, u32, &str)]) -> (CaseDatabase, Vec<Uuid>) {
    let mut db = CaseDatabase::new();
    let mut ids = Vec::new();
    for (name, year, holding) in holdings {
        let case = Case::new(*name, *name, *year, Court::Appellate, "US-CA")
            .with_issue("patentability of software inventions")
            .with_holding(*holding);
        ids.push(case.id);
        db.add_case(case);
    }
    (db, ids)
}

#[test]
fn conflicting_precedents_need_opposite_polarity() {
    let (db, ids) = db_with(&[
        ("First", 2010, "Software is patentable"),
        ("Second", 2015, "Software is not patentable"),
    ]);
    let conflicts = db.find_conflicting_precedents("US-CA", Court::Appellate);
    assert_eq!(conflicts.len(), 1);
    assert_eq!((conflicts[0].0, conflicts[0].1), (ids[0], ids[1]));
    assert!(conflicts[0].2.contains("patentability of software"));
}

#[test]
fn substring_not_is_no_conflict() {
    // 0.1.6 flagged this pair because "notice" contains "not".
    let (db, _) = db_with(&[
        ("First", 2010, "Notice was sufficient"),
        ("Second", 2015, "Service was sufficient"),
    ]);
    assert!(
        db.find_conflicting_precedents("US-CA", Court::Appellate)
            .is_empty()
    );
}

#[test]
fn negation_without_the_word_not_is_found() {
    // 0.1.6 missed this: neither holding contains "not".
    let (db, _) = db_with(&[
        ("First", 2010, "There is no duty of care to trespassers"),
        (
            "Second",
            2015,
            "A duty of care to trespassers is established",
        ),
    ]);
    assert_eq!(
        db.find_conflicting_precedents("US-CA", Court::Appellate)
            .len(),
        1
    );
}

#[test]
fn same_direction_and_other_issue_are_no_conflict() {
    let (mut db, _) = db_with(&[
        ("First", 2010, "Software is not patentable"),
        ("Second", 2015, "Software is not patentable here"),
    ]);
    let other = Case::new("Third", "Third", 2016, Court::Appellate, "US-CA")
        .with_issue("zoning variances for farms")
        .with_holding("Software is patentable");
    db.add_case(other);
    assert!(
        db.find_conflicting_precedents("US-CA", Court::Appellate)
            .is_empty()
    );
}

#[test]
fn overruled_cases_do_not_conflict() {
    let (mut db, ids) = db_with(&[
        ("First", 2010, "Software is patentable"),
        ("Second", 2015, "Software is not patentable"),
    ]);
    for case in db.iter_mut() {
        if case.id == ids[0] {
            case.overruled = true;
        }
    }
    assert!(
        db.find_conflicting_precedents("US-CA", Court::Appellate)
            .is_empty()
    );
}

#[test]
fn distinguish_keeps_its_factors() {
    let precedent = Case::new("A", "A", 1950, Court::Supreme, "US");
    let current = Case::new("B", "B", 2020, Court::Trial, "US");
    let factors = vec![
        "goods versus services".to_string(),
        "commercial versus consumer".to_string(),
    ];
    let p = Precedent::distinguish_recorded(&precedent, &current, factors.clone());
    assert_eq!(p.reasons.distinguishing_factors, factors);
    assert!(p.precedent.was_distinguished());
    assert!(p.reasons.modifications.is_empty());

    let followed =
        Precedent::follow_recorded(&precedent, &current, Some(vec!["only for goods".into()]));
    assert_eq!(followed.reasons.modifications, ["only for goods"]);
    assert!(followed.reasons.distinguishing_factors.is_empty());
    assert_eq!(
        followed.precedent.application,
        PrecedentApplication::Limited
    );

    let mut db = CaseDatabase::new();
    db.add_precedent(Precedent {
        case_id: precedent.id,
        target_case_id: current.id,
        weight: PrecedentWeight::Persuasive,
        application: PrecedentApplication::Followed,
    });
    db.add_recorded_precedent(p);
    let recorded: Vec<_> = db.recorded_precedents().collect();
    assert_eq!(recorded.len(), 2);
    assert!(recorded[0].1.distinguishing_factors.is_empty());
    assert_eq!(recorded[1].1.distinguishing_factors, factors);
}

#[test]
fn precedent_is_constructible_as_in_0_1_6() {
    // Review finding: private fields made this struct literal (valid
    // in 0.1.6) fail to compile outside the crate.
    let p = Precedent {
        case_id: Uuid::nil(),
        target_case_id: Uuid::nil(),
        weight: PrecedentWeight::Binding,
        application: PrecedentApplication::Affirmed,
    };
    assert!(p.is_binding());
}

#[cfg(feature = "serde")]
#[test]
fn reasons_round_trip_and_old_json_reads() {
    let precedent = Case::new("A", "A", 1950, Court::Supreme, "US");
    let current = Case::new("B", "B", 2020, Court::Trial, "US");
    let mut db = CaseDatabase::new();
    db.add_recorded_precedent(Precedent::distinguish_recorded(
        &precedent,
        &current,
        vec!["differs".into()],
    ));
    let json = serde_json::to_string(&db).unwrap();
    let back: CaseDatabase = serde_json::from_str(&json).unwrap();
    let recorded: Vec<_> = back.recorded_precedents().collect();
    assert_eq!(recorded[0].1.distinguishing_factors, ["differs"]);
    // A 0.1.6 document has no reasons.
    let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
    if let Some(obj) = value.as_object_mut() {
        obj.remove("precedent_reasons");
    }
    let old: CaseDatabase = serde_json::from_value(value).unwrap();
    let recorded: Vec<_> = old.recorded_precedents().collect();
    assert_eq!(recorded.len(), 1);
    assert!(recorded[0].1.distinguishing_factors.is_empty());
}

#[test]
fn unrepresentable_years_do_not_panic() {
    // Review finding: Case::new panicked for 300_000 and dated u32::MAX
    // to the year -1.
    for year in [300_000, u32::MAX, 262_143] {
        let case = Case::new("c", "c", year, Court::Supreme, "US");
        assert_eq!(case.date, NaiveDate::MIN, "{year}");
        assert!(matches!(
            Case::try_new("c", "c", year, Court::Supreme, "US"),
            Err(crate::build_error::BuildError::OutOfRange { .. })
        ));
    }
    let ok = Case::try_new("c", "c", 262_142, Court::Supreme, "US");
    assert_eq!(
        ok.map(|c| c.date),
        Ok(NaiveDate::from_ymd_opt(262_142, 1, 1).unwrap_or_default())
    );
}
