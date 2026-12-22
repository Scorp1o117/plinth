use super::*;
use serde_json::json;

fn models() -> Vec<host::ModelRow> {
    vec![
        host::ModelRow {
            id: "演示/模型 v2".into(),
            input_modalities: Some(vec!["text".into(), "image".into()]),
        },
        host::ModelRow {
            id: "cloud/model".into(),
            input_modalities: None,
        },
    ]
}

#[test]
fn stdio_mode_is_explicit_and_has_no_extra_arguments() {
    assert!(is_stdio_mode(&["--mcp-stdio".to_string()]));
    for args in [
        vec![],
        vec!["--remove-cli-path".to_string()],
        vec!["--mcp-stdio".to_string(), "extra".to_string()],
        vec!["--mcp-stdio=1".to_string()],
    ] {
        assert!(!is_stdio_mode(&args), "{args:?}");
    }
}

#[test]
fn prompt_names_tool_arguments_models_and_capabilities() {
    let call = build_prompt(PromptKind::Call, &models()).expect("bounded prompt");
    assert!(call.contains("请求 / Request: tools/call"));
    assert!(call.contains("工具 / Tool: plinth_list_models"));
    assert!(call.contains("参数 / Arguments: {}"));
    assert!(call.contains("演示/模型 v2 — text, image"));
    assert!(call.contains("cloud/model — 能力未知 / capabilities unknown"));
    assert!(!call.contains("PRIVATE"));

    let list = build_prompt(PromptKind::List, &[]).expect("empty prompt");
    assert!(list.contains("请求 / Request: tools/list"));
    assert!(list.contains("（无模型名 / no model names）"));

    let huge = host::ModelRow {
        id: "x".repeat(MAX_PROMPT_UNITS),
        input_modalities: None,
    };
    assert!(build_prompt(PromptKind::Call, &[huge]).is_err());
    let nul = host::ModelRow {
        id: "x\0y".into(),
        input_modalities: None,
    };
    assert!(build_prompt(PromptKind::Call, &[nul]).is_err());
}

#[test]
fn request_id_accepts_only_strings_and_safe_integers() {
    assert_eq!(request_id(&json!("c1")), Some(RequestId::Text("c1".into())));
    assert_eq!(request_id(&json!(7)), Some(RequestId::Number(7)));
    assert_eq!(request_id(&json!(7.0)), Some(RequestId::Number(7)));
    assert_eq!(request_id(&json!(9_007_199_254_740_991_i64)), Some(RequestId::Number(9_007_199_254_740_991)));
    assert_eq!(request_id(&json!(9_007_199_254_740_992_i64)), None);
    assert_eq!(request_id(&json!({ "id": 1 })), None);
    assert_eq!(request_id(&json!(null)), None);
}
