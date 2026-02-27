//! Tests for resolving plans: no imports, and one import with mock loader.

use mmm_dsl::{
    DefinitionKind, FileLoader, ImportSource, Loader, RawDefinition, resolve, resolve_yaml_string,
};

/// Loader that returns a fixed library for a specific path (for testing).
struct MockLoader {
    lib_yaml: String,
}

impl Loader for MockLoader {
    fn load(&self, source: &ImportSource) -> Result<RawDefinition, mmm_dsl::DslError> {
        match source {
            ImportSource::File(path) => {
                if path.to_string_lossy().contains("lib/")
                    || path.to_string_lossy().contains("steps")
                {
                    mmm_dsl::parse_str(&self.lib_yaml, None)
                } else {
                    Err(mmm_dsl::DslError::Resolve {
                        symbol: path.to_string_lossy().to_string(),
                        message: "not found".to_string(),
                    })
                }
            }
            _ => Err(mmm_dsl::DslError::Resolve {
                symbol: "mcp".to_string(),
                message: "not supported".to_string(),
            }),
        }
    }
}

#[test]
fn resolve_plan_that_imports_nothing() {
    let plan_yaml = r#"
name: no-imports-plan
goal: "Just run"
agents: []
steps:
  - name: reply
    run: agent.reply
    with:
      payload: "done"
"#;
    let raw = mmm_dsl::parse_str(plan_yaml, None).expect("parse");
    let loader = MockLoader {
        lib_yaml: String::new(),
    };
    let compiled = resolve(raw, &loader).expect("resolve should succeed");
    assert_eq!(compiled.kind, DefinitionKind::Plan);
    assert_eq!(compiled.name, "no-imports-plan");
    let body = match &compiled.body {
        mmm_dsl::CompiledBody::Plan(p) => p,
        _ => panic!("expected Plan body"),
    };
    assert_eq!(body.steps.len(), 1);
    assert_eq!(body.steps[0].name.as_deref(), Some("reply"));
}

#[test]
fn resolve_plan_that_imports_one_library() {
    let lib_yaml = r#"
merge_and_call_llm:
  steps:
    - name: build-prompt
      run: prompt.merge
      with:
        system: "{{ with.system }}"
        user: "{{ with.user }}"
      output: merged_prompt
    - name: call-llm
      run: llm.complete
      with:
        prompt: "{{ merged_prompt }}"
      output: llm_response
"#;
    let plan_yaml = r#"
name: plan-with-import
goal: "Use library"
imports:
  - from: lib/steps.yaml
    use: [merge_and_call_llm]
steps:
  - name: use-seq
    uses: merge_and_call_llm
    with:
      system: "You are helpful."
      user: "Hello"
    output: llm_response
"#;
    let raw = mmm_dsl::parse_str(plan_yaml, None).expect("parse plan");
    let loader = MockLoader {
        lib_yaml: lib_yaml.to_string(),
    };
    let compiled = resolve(raw, &loader).expect("resolve should succeed");
    assert_eq!(compiled.name, "plan-with-import");
    let body = match &compiled.body {
        mmm_dsl::CompiledBody::Plan(p) => p,
        _ => panic!("expected Plan body"),
    };
    assert!(
        body.steps.len() >= 2,
        "UseSequence should be expanded into at least 2 steps"
    );
}

#[test]
fn resolve_yaml_string_returns_outcome_with_name_and_suggested_path() {
    let yaml = r#"
name: my-plan
goal: "test"
agents: []
steps:
  - name: done
    run: agent.reply
    with:
      payload: "ok"
"#;
    let loader = FileLoader::new(std::path::Path::new("."));
    let outcome = resolve_yaml_string(yaml, &loader);
    assert_eq!(outcome.name, "my-plan");
    assert!(!outcome.kind.is_empty());
    assert!(outcome.suggested_path.contains("my-plan"));
    assert!(
        outcome.errors.is_empty(),
        "expected no errors: {:?}",
        outcome.errors
    );
}
