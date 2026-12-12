//! Firebase Firestore REST persistence for Assistants and Call History (`arsuai-calling`).

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const FIRESTORE_BASE: &str =
    "https://firestore.googleapis.com/v1/projects/arsuai-calling/databases/(default)/documents";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantConfig {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub model: String,
    pub voice: String,
    pub objective: String,
    pub system_prompt: String,
    pub first_message: String,
    pub reply_language: String,
    pub input_language: String,
    pub turn_detection: String,
    pub hangup_call: bool,
    pub handoff_to_user: bool,
    #[serde(default)]
    pub variables: Vec<Value>,
}

impl Default for AssistantConfig {
    fn default() -> Self {
        Self {
            id: "asst-1".into(),
            name: "Parrot Assistant".into(),
            provider: "Gemini".into(),
            model: "gemini-3.1-flash-live-preview".into(),
            voice: "Aoede".into(),
            objective: "Help with everyday questions and practical tasks through clear, natural conversation.".into(),
            system_prompt: "You are Parrot, a helpful AI voice assistant answering phone calls naturally and concisely.".into(),
            first_message: "Hello, welcome to Arsu AI. How can I help you today?".into(),
            reply_language: "Automatic".into(),
            input_language: "Automatic".into(),
            turn_detection: "default (server_vad)".into(),
            hangup_call: true,
            handoff_to_user: true,
            variables: Vec::new(),
        }
    }
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())
}

pub async fn save_doc(
    collection: &str,
    doc_id: &str,
    payload: &Value,
    id_token: Option<&str>,
) -> Result<(), String> {
    let url = format!("{FIRESTORE_BASE}/{collection}/{doc_id}");
    let body = json!({
        "fields": {
            "payload": { "stringValue": serde_json::to_string(payload).map_err(|e| e.to_string())? },
            "updatedAt": { "integerValue": now_ms().to_string() }
        }
    });
    let http = client()?;
    let mut rb = http.patch(&url).json(&body);
    if let Some(tok) = id_token {
        rb = rb.bearer_auth(tok);
    }
    let resp = rb
        .send()
        .await
        .map_err(|e| format!("Firestore save failed: {e}"))?;
    if !resp.status().is_success() {
        let txt = resp.text().await.unwrap_or_default();
        return Err(format!("Firestore save error: {txt}"));
    }
    Ok(())
}

pub async fn list_docs(collection: &str, id_token: Option<&str>) -> Result<Vec<Value>, String> {
    let url = format!("{FIRESTORE_BASE}/{collection}?pageSize=50");
    let http = client()?;
    let mut rb = http.get(&url);
    if let Some(tok) = id_token {
        rb = rb.bearer_auth(tok);
    }
    let resp = rb
        .send()
        .await
        .map_err(|e| format!("Firestore list failed: {e}"))?;
    if !resp.status().is_success() {
        let txt = resp.text().await.unwrap_or_default();
        return Err(format!("Firestore list error: {txt}"));
    }
    let root: Value = resp.json().await.map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    if let Some(docs) = root.get("documents").and_then(|d| d.as_array()) {
        for d in docs {
            if let Some(raw) = d
                .get("fields")
                .and_then(|f| f.get("payload"))
                .and_then(|p| p.get("stringValue"))
                .and_then(|s| s.as_str())
            {
                if let Ok(parsed) = serde_json::from_str::<Value>(raw) {
                    out.push(parsed);
                }
            }
        }
    }
    Ok(out)
}

pub async fn delete_doc(
    collection: &str,
    doc_id: &str,
    id_token: Option<&str>,
) -> Result<(), String> {
    let url = format!("{FIRESTORE_BASE}/{collection}/{doc_id}");
    let http = client()?;
    let mut rb = http.delete(&url);
    if let Some(tok) = id_token {
        rb = rb.bearer_auth(tok);
    }
    let resp = rb
        .send()
        .await
        .map_err(|e| format!("Firestore delete failed: {e}"))?;
    if !resp.status().is_success() {
        let txt = resp.text().await.unwrap_or_default();
        return Err(format!("Firestore delete error: {txt}"));
    }
    Ok(())
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}
