use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::Path;
use zylcode_core::intelligence::impact::{analyze_repository, ChangeSpec};

#[derive(Deserialize)]
struct Scenario {
    id: String,
    change: Change,
    direct: Vec<String>,
    transitive: Vec<String>,
    tests: Vec<String>,
    must_not_claim: Vec<String>,
}

#[derive(Deserialize)]
struct Change {
    kind: String,
    value: String,
}

#[test]
fn phase2b_held_out_impact_corpus_has_twenty_scenarios_and_zero_false_claim_fields() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/phase2b_impact_scenarios.json");
    let raw = std::fs::read_to_string(path).expect("held-out scenario corpus");
    let scenarios: Vec<Scenario> =
        serde_json::from_str(&raw).expect("valid held-out scenario JSON");

    assert_eq!(scenarios.len(), 20);
    let ids: BTreeSet<_> = scenarios.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids.len(), 20);

    for scenario in &scenarios {
        assert!(matches!(scenario.change.kind.as_str(), "file" | "symbol"));
        assert!(!scenario.change.value.trim().is_empty());
        assert!(!scenario.direct.is_empty());
        for forbidden in &scenario.must_not_claim {
            assert!(!scenario.direct.contains(forbidden));
            assert!(!scenario.transitive.contains(forbidden));
            assert!(!scenario.tests.contains(forbidden));
        }
    }
}

#[test]
fn phase2b_impact_scenarios_execute_against_real_transitive_fixture() {
    let temp = tempfile::tempdir().expect("benchmark repo");
    let src = temp.path().join("src");
    std::fs::create_dir_all(&src).expect("create src");
    std::fs::write(
        temp.path().join("package.json"),
        r#"{"name":"phase2b-benchmark","version":"1.0.0"}"#,
    )
    .expect("manifest");

    for n in 1..=20 {
        let suffix = format!("{n:02}");
        let scene = format!("scene{suffix}");
        let consumer = format!("consumer{suffix}");
        let app = format!("app{suffix}");
        std::fs::write(
            src.join(format!("{scene}.ts")),
            "export function changeMe(): number { return 1; }\n",
        )
        .unwrap();
        std::fs::write(
            src.join(format!("{consumer}.ts")),
            format!("import {{ changeMe }} from \"./{scene}\";\nexport function consume() {{ return changeMe(); }}\n"),
        )
        .unwrap();
        std::fs::write(
            src.join(format!("{app}.ts")),
            format!("import {{ consume }} from \"./{consumer}\";\nexport function run() {{ return consume(); }}\n"),
        )
        .unwrap();
        std::fs::write(
            src.join(format!("{scene}.test.ts")),
            format!("import {{ changeMe }} from \"./{scene}\";\nvoid changeMe();\n"),
        )
        .unwrap();
        std::fs::write(
            src.join(format!("unrelated{suffix}.ts")),
            "export const unrelated = true;\n",
        )
        .unwrap();
    }

    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/phase2b_impact_scenarios.json");
    let raw = std::fs::read_to_string(path).expect("held-out scenario corpus");
    let scenarios: Vec<Scenario> =
        serde_json::from_str(&raw).expect("valid held-out scenario JSON");

    for scenario in scenarios {
        let report = analyze_repository(
            temp.path(),
            &ChangeSpec::File(scenario.change.value.clone()),
            2,
        );

        let transitive: BTreeSet<_> = report
            .transitively_affected
            .iter()
            .map(|item| item.subject.as_str())
            .collect();
        let mut closure: BTreeSet<_> = transitive.clone();
        closure.extend(
            report
                .directly_affected
                .iter()
                .map(|item| item.subject.as_str()),
        );
        for expected in &scenario.transitive {
            assert!(
                closure.contains(expected.as_str()),
                "{} missing {} in {closure:?}",
                scenario.id,
                expected
            );
        }
        for forbidden in &scenario.must_not_claim {
            assert!(
                !report
                    .directly_affected
                    .iter()
                    .any(|item| item.subject == *forbidden),
                "{} false direct claim on {forbidden}",
                scenario.id
            );
            assert!(
                !report
                    .transitively_affected
                    .iter()
                    .any(|item| item.subject == *forbidden),
                "{} false transitive claim on {forbidden}",
                scenario.id
            );
        }
        let tests: BTreeSet<_> = report
            .tests_at_risk
            .iter()
            .map(|item| item.subject.as_str())
            .collect();
        for expected in &scenario.tests {
            assert!(
                tests.contains(expected.as_str()),
                "{} missing test risk {} in {tests:?}",
                scenario.id,
                expected
            );
        }
    }
}
