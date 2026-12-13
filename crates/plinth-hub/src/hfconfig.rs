//! `config.json` of a Hugging Face transformers repository: just the fields the hub needs.

use serde::Serialize;
use serde_json::Value;

use crate::error::{HubError, Result};

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct HfConfig {
    /// Class names such as `Qwen3MoeForCausalLM`.
    pub architectures: Vec<String>,
    pub model_type: Option<String>,
    pub hidden_size: Option<u64>,
    pub num_hidden_layers: Option<u64>,
    pub num_attention_heads: Option<u64>,
    pub num_key_value_heads: Option<u64>,
    /// Explicit `head_dim`, else hidden_size / heads.
    pub head_dim: Option<u64>,
    pub intermediate_size: Option<u64>,
    pub vocab_size: Option<u64>,
    pub max_position_embeddings: Option<u64>,
    pub rope_theta: Option<f64>,
    pub sliding_window: Option<u64>,
    /// Per-layer kinds (`full_attention`, `sliding_attention`, `linear_attention`, ...), when the config lists them.
    pub layer_types: Vec<String>,
    pub n_experts: Option<u64>,
    pub experts_per_token: Option<u64>,
    pub moe_intermediate_size: Option<u64>,
    pub shared_experts: Option<u64>,
    /// MLA (DeepSeek style) latent sizes.
    pub kv_lora_rank: Option<u64>,
    pub qk_rope_head_dim: Option<u64>,
    pub quant_method: Option<String>,
    pub quant_bits: Option<u64>,
    /// `torch_dtype` / `dtype`.
    pub dtype: Option<String>,
    pub tie_word_embeddings: Option<bool>,
    pub is_encoder_decoder: bool,
    /// The values above came from a nested `text_config` (multimodal wrapper).
    pub nested_text_config: bool,
    /// The config has a vision/audio part.
    pub multimodal: bool,
}

fn u(v: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|k| v.get(*k).and_then(Value::as_u64))
}

fn text_section(root: &Value) -> Option<&Value> {
    for k in ["text_config", "llm_config", "language_config"] {
        if let Some(s) = root.get(k).filter(|s| s.is_object()) {
            return Some(s);
        }
    }
    root.get("thinker_config").and_then(|t| t.get("text_config")).filter(|s| s.is_object())
}

impl HfConfig {
    pub fn parse(bytes: &[u8]) -> Result<HfConfig> {
        let root: Value = serde_json::from_slice(bytes).map_err(|e| HubError::Config(format!("config.json: {e}")))?;
        if !root.is_object() {
            return Err(HubError::Config("config.json is not a JSON object".into()));
        }
        let sub = text_section(&root);
        // Look in the text section first, then at the top level.
        let uu = |keys: &[&str]| sub.and_then(|s| u(s, keys)).or_else(|| u(&root, keys));
        let ff = |k: &str| sub.and_then(|s| s.get(k).and_then(Value::as_f64)).or_else(|| root.get(k).and_then(Value::as_f64));
        let ss = |k: &str| {
            sub.and_then(|s| s.get(k).and_then(Value::as_str)).or_else(|| root.get(k).and_then(Value::as_str)).map(str::to_string)
        };
        let bb = |k: &str| sub.and_then(|s| s.get(k).and_then(Value::as_bool)).or_else(|| root.get(k).and_then(Value::as_bool));

        let architectures = root
            .get("architectures")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let hidden = uu(&["hidden_size", "n_embd", "d_model", "dim"]);
        let heads = uu(&["num_attention_heads", "n_head", "num_heads"]);
        let head_dim = uu(&["head_dim"]).or_else(|| match (hidden, heads) {
            (Some(h), Some(n)) if n > 0 => Some(h / n),
            _ => None,
        });
        let rope_theta = ff("rope_theta").or_else(|| {
            // newer configs nest it: rope_parameters.rope_theta
            let rp = sub.and_then(|s| s.get("rope_parameters")).or_else(|| root.get("rope_parameters"));
            rp.and_then(|r| r.get("rope_theta")).and_then(Value::as_f64)
        });
        let layer_types = sub
            .and_then(|s| s.get("layer_types"))
            .or_else(|| root.get("layer_types"))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let qc = sub.and_then(|s| s.get("quantization_config")).or_else(|| root.get("quantization_config"));
        let quant_method = qc.and_then(|q| q.get("quant_method").and_then(Value::as_str)).map(str::to_string);
        let quant_bits = qc.and_then(|q| u(q, &["bits", "num_bits", "w_bit"]));
        let dtype = ss("torch_dtype").or_else(|| ss("dtype"));
        let multimodal = ["vision_config", "audio_config", "visual", "vision_tower", "mm_projector_type"]
            .iter()
            .any(|k| root.get(*k).is_some());

        Ok(HfConfig {
            architectures,
            model_type: root.get("model_type").and_then(Value::as_str).map(str::to_string),
            hidden_size: hidden,
            num_hidden_layers: uu(&["num_hidden_layers", "n_layer", "num_layers", "n_layers"]),
            num_attention_heads: heads,
            num_key_value_heads: uu(&["num_key_value_heads", "n_head_kv", "num_kv_heads", "multi_query_group_num"]),
            head_dim,
            intermediate_size: uu(&["intermediate_size", "ffn_hidden_size", "n_inner"]),
            vocab_size: uu(&["vocab_size", "padded_vocab_size"]),
            max_position_embeddings: uu(&["max_position_embeddings", "n_positions", "max_sequence_length", "seq_length", "model_max_length"]),
            rope_theta,
            sliding_window: uu(&["sliding_window", "attention_window", "sliding_window_size"]),
            layer_types,
            n_experts: uu(&["num_experts", "n_routed_experts", "num_local_experts", "moe_num_experts"]),
            experts_per_token: uu(&["num_experts_per_tok", "num_experts_per_token", "moe_top_k", "top_k_experts"]),
            moe_intermediate_size: uu(&["moe_intermediate_size", "expert_intermediate_size"]),
            shared_experts: uu(&["n_shared_experts", "num_shared_experts"]),
            kv_lora_rank: uu(&["kv_lora_rank"]),
            qk_rope_head_dim: uu(&["qk_rope_head_dim"]),
            quant_method,
            quant_bits,
            dtype,
            tie_word_embeddings: bb("tie_word_embeddings"),
            is_encoder_decoder: bb("is_encoder_decoder").unwrap_or(false),
            nested_text_config: sub.is_some(),
            multimodal,
        })
    }

    pub fn is_moe(&self) -> bool {
        self.n_experts.unwrap_or(0) > 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_llama() {
        let c = HfConfig::parse(
            br#"{"architectures":["LlamaForCausalLM"],"model_type":"llama","hidden_size":4096,"num_hidden_layers":32,
            "num_attention_heads":32,"num_key_value_heads":8,"intermediate_size":14336,"vocab_size":128256,
            "max_position_embeddings":131072,"rope_theta":500000.0,"torch_dtype":"bfloat16"}"#,
        )
        .unwrap();
        assert_eq!(c.architectures, vec!["LlamaForCausalLM"]);
        assert_eq!(c.head_dim, Some(128));
        assert_eq!(c.num_key_value_heads, Some(8));
        assert_eq!(c.rope_theta, Some(500000.0));
        assert!(!c.is_moe() && !c.nested_text_config && !c.multimodal);
        assert_eq!(c.dtype.as_deref(), Some("bfloat16"));
    }

    #[test]
    fn nested_text_config_moe_and_quant() {
        let c = HfConfig::parse(
            br#"{"architectures":["Foo"],"model_type":"foo","vision_config":{"hidden_size":1},
            "text_config":{"hidden_size":2048,"num_hidden_layers":48,"num_attention_heads":32,"num_key_value_heads":4,
            "head_dim":128,"num_experts":128,"num_experts_per_tok":8,"moe_intermediate_size":768,
            "layer_types":["sliding_attention","full_attention"],"sliding_window":1024,
            "rope_parameters":{"rope_theta":1000000.0}},
            "quantization_config":{"quant_method":"gptq","bits":4}}"#,
        )
        .unwrap();
        assert!(c.nested_text_config && c.multimodal && c.is_moe());
        assert_eq!(c.hidden_size, Some(2048));
        assert_eq!(c.head_dim, Some(128));
        assert_eq!(c.n_experts, Some(128));
        assert_eq!(c.layer_types.len(), 2);
        assert_eq!(c.sliding_window, Some(1024));
        assert_eq!(c.rope_theta, Some(1_000_000.0));
        assert_eq!((c.quant_method.as_deref(), c.quant_bits), (Some("gptq"), Some(4)));
    }

    #[test]
    fn a_context_length_that_only_the_nested_text_config_states_is_read() {
        // Qwen4's config keeps the text model's length in `text_config` and leaves the top level without one: reading
        // only the top level would answer "unknown" for a model that states 1M (issue #279).
        let c = HfConfig::parse(
            br#"{"architectures":["Qwen4ForConditionalGeneration"],"model_type":"qwen4","vision_config":{"hidden_size":1},
            "text_config":{"hidden_size":2048,"num_hidden_layers":40,"num_attention_heads":16,"num_key_value_heads":2,
            "head_dim":256,"max_position_embeddings":1048576,"rope_parameters":{"rope_theta":1000000.0}}}"#,
        )
        .unwrap();
        assert!(c.nested_text_config);
        assert_eq!(c.max_position_embeddings, Some(1_048_576));
        assert_eq!(c.num_key_value_heads, Some(2));
        assert_eq!(c.head_dim, Some(256));
    }

    #[test]
    fn rejects_non_object() {
        assert!(HfConfig::parse(b"[1]").is_err());
        assert!(HfConfig::parse(b"nope").is_err());
    }
}
