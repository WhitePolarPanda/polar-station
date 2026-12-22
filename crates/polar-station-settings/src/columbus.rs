use crate::ValidationError;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const DEFAULT_COLUMBUS_REVIEW: &str = include_str!("columbus-review-prompt.md");

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColumbusPromptSettings {
    pub revision: u64,
    pub instruction: Option<String>,
}

impl ColumbusPromptSettings {
    pub fn effective(&self) -> &str {
        self.instruction
            .as_deref()
            .unwrap_or(DEFAULT_COLUMBUS_REVIEW)
    }

    pub fn validate(&self) -> Result<(), ValidationError> {
        if self
            .instruction
            .as_ref()
            .is_some_and(|s| s.trim().is_empty() || s.len() > 16384)
        {
            return Err(ValidationError::ColumbusInstruction);
        }
        Ok(())
    }
}

/// The editor uses a two-candidate example of the exact production schema.
pub fn columbus_review_schema(offset: usize, count: usize) -> Value {
    let keys = json!({"type":"integer","enum":(offset..offset+count).collect::<Vec<_>>()});
    let text = json!({"type":"string"});
    json!({"type":"object","additionalProperties":false,"required":["summary","title","decisions","omitted","suggestions","perspective","topic_notes"],"properties":{
        "summary":text,"title":text,"perspective":text,"topic_notes":{"type":"array","items":{"type":"object","additionalProperties":false,
        "required":["path","explanation"],"properties":{"path":{"type":"array","items":text},"explanation":text}}},"suggestions":{"type":"array","items":text},"omitted":{"type":"array","items":keys},"decisions":{"type":"array","items":{"type":"object","additionalProperties":false,
        "required":["key","relevance","reason","paraphrase","topics","keywords"],"properties":{
        "key":keys,"relevance":{"type":"string","enum":["direct","related"]},
        "paraphrase":{"type":"string","minLength":1,"maxLength":160,"description":"One short, unquoted display sentence grounded in this candidate, in the language of the source. Preserve questions, negation and conditions. Omit unsupported candidates."},"reason":text,"keywords":{"type":"array","items":text},
        "topics":{"type":"array","items":{"type":"object","additionalProperties":false,
        "required":["path","reason","evidence","existing"],"properties":{"path":{"type":"array","items":text},
        "reason":text,"evidence":keys,"existing":{"type":["integer","null"]}}}}}}}}})
}
