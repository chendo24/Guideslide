use crate::model::BuiltInModelPreset;
use candle_core::quantized::gguf_file::{self, Value as GgufValue};
use candle_core::{Device, Tensor};
use candle_transformers::models::quantized_qwen2::ModelWeights;
use std::collections::HashMap;
use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Sentinel error returned when the user clicks "Annuleren" during download or rewriting.
pub const CANCELLED_ERR: &str = "__GUIDESLIDE_CANCELLED__";

static AI_CANCEL_FLAG: AtomicBool = AtomicBool::new(false);

pub fn reset_cancel_flag() {
    AI_CANCEL_FLAG.store(false, Ordering::SeqCst);
}

pub fn request_cancel() {
    AI_CANCEL_FLAG.store(true, Ordering::SeqCst);
}

pub fn is_cancelled() -> bool {
    AI_CANCEL_FLAG.load(Ordering::Relaxed)
}

/// Pure-Rust GPT-2 / Qwen2.5 byte-level BPE tokenizer loaded directly from GGUF metadata.
/// Requires zero external tokenizer files, zero C++ libraries, and zero external executables.
pub struct GgufBpeTokenizer {
    id_to_token: Vec<String>,
    token_to_id: HashMap<String, u32>,
    merges: HashMap<(String, String), usize>,
    byte_to_char: [char; 256],
    char_to_byte: HashMap<char, u8>,
    pub im_start_id: u32,
    pub im_end_id: u32,
    pub eos_id: u32,
}

impl GgufBpeTokenizer {
    pub fn from_gguf(ct: &gguf_file::Content) -> Result<Self, String> {
        let tokens_val = ct
            .metadata
            .get("tokenizer.ggml.tokens")
            .ok_or_else(|| "Het taalbestand van de schrijfhulp is onvolledig.".to_string())?;
        let GgufValue::Array(tok_arr) = tokens_val else {
            return Err("Het taalbestand van de schrijfhulp is ongeldig.".to_string());
        };

        let mut id_to_token = Vec::with_capacity(tok_arr.len());
        let mut token_to_id = HashMap::with_capacity(tok_arr.len());
        for (idx, item) in tok_arr.iter().enumerate() {
            let s = match item {
                GgufValue::String(s) => s.clone(),
                _ => String::new(),
            };
            token_to_id.insert(s.clone(), idx as u32);
            id_to_token.push(s);
        }

        let mut merges = HashMap::new();
        if let Some(GgufValue::Array(merge_arr)) = ct.metadata.get("tokenizer.ggml.merges") {
            merges.reserve(merge_arr.len());
            for (rank, item) in merge_arr.iter().enumerate() {
                if let GgufValue::String(line) = item {
                    if let Some((a, b)) = line.split_once(' ') {
                        merges.insert((a.to_string(), b.to_string()), rank);
                    }
                }
            }
        }

        let (byte_to_char, char_to_byte) = build_gpt2_byte_maps();
        let eos_id = ct
            .metadata
            .get("tokenizer.ggml.eos_token_id")
            .and_then(|v| v.to_u32().ok())
            .or_else(|| token_to_id.get("<|im_end|>").copied())
            .unwrap_or(151645);
        let im_start_id = token_to_id.get("<|im_start|>").copied().unwrap_or(151644);
        let im_end_id = token_to_id.get("<|im_end|>").copied().unwrap_or(eos_id);

        Ok(Self {
            id_to_token,
            token_to_id,
            merges,
            byte_to_char,
            char_to_byte,
            im_start_id,
            im_end_id,
            eos_id,
        })
    }

    pub fn encode_text(&self, text: &str) -> Vec<u32> {
        let mut out = Vec::new();
        for chunk in pretokenize_chunks(text) {
            if chunk.is_empty() {
                continue;
            }
            let encoded: String = chunk
                .as_bytes()
                .iter()
                .map(|&b| self.byte_to_char[b as usize])
                .collect();

            if let Some(&id) = self.token_to_id.get(&encoded) {
                out.push(id);
                continue;
            }

            let pieces = self.bpe_merge(&encoded);
            for piece in pieces {
                if let Some(&id) = self.token_to_id.get(&piece) {
                    out.push(id);
                } else {
                    for ch in piece.chars() {
                        let s = ch.to_string();
                        if let Some(&id) = self.token_to_id.get(&s) {
                            out.push(id);
                        }
                    }
                }
            }
        }
        out
    }

    pub fn encode_qwen_chat(
        &self,
        system_prompt: &str,
        user_prompt: &str,
        assistant_prefix: &str,
    ) -> Vec<u32> {
        let nl = self.encode_text("\n");
        let mut ids = Vec::with_capacity(256);
        ids.push(self.im_start_id);
        ids.extend(self.encode_text("system\n"));
        ids.extend(self.encode_text(system_prompt));
        ids.push(self.im_end_id);
        ids.extend(&nl);

        ids.push(self.im_start_id);
        ids.extend(self.encode_text("user\n"));
        ids.extend(self.encode_text(user_prompt));
        ids.push(self.im_end_id);
        ids.extend(&nl);

        ids.push(self.im_start_id);
        ids.extend(self.encode_text("assistant\n"));
        if !assistant_prefix.is_empty() {
            ids.extend(self.encode_text(assistant_prefix));
        }
        ids
    }

    pub fn decode_tokens(&self, tokens: &[u32]) -> String {
        let mut raw_bytes = Vec::with_capacity(tokens.len() * 4);
        for &id in tokens {
            if id == self.im_start_id || id == self.im_end_id || id == self.eos_id {
                continue;
            }
            let Some(tok) = self.id_to_token.get(id as usize) else {
                continue;
            };
            if tok.starts_with("<|") && tok.ends_with("|>") {
                continue;
            }
            for ch in tok.chars() {
                if let Some(&b) = self.char_to_byte.get(&ch) {
                    raw_bytes.push(b);
                } else {
                    let mut buf = [0u8; 4];
                    raw_bytes.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
        String::from_utf8_lossy(&raw_bytes).into_owned()
    }

    fn bpe_merge(&self, word: &str) -> Vec<String> {
        let mut parts: Vec<String> = word.chars().map(|c| c.to_string()).collect();
        if parts.len() <= 1 || self.merges.is_empty() {
            return parts;
        }

        loop {
            let mut best_rank = usize::MAX;
            let mut best_idx = None;
            for i in 0..parts.len().saturating_sub(1) {
                if let Some(&rank) = self.merges.get(&(parts[i].clone(), parts[i + 1].clone())) {
                    if rank < best_rank {
                        best_rank = rank;
                        best_idx = Some(i);
                    }
                }
            }
            let Some(idx) = best_idx else {
                break;
            };
            let merged = format!("{}{}", parts[idx], parts[idx + 1]);
            parts[idx] = merged;
            parts.remove(idx + 1);
            if parts.len() <= 1 {
                break;
            }
        }
        parts
    }
}

/// Canonical GPT-2 / Qwen2.5 byte <-> printable Unicode bijection.
fn build_gpt2_byte_maps() -> ([char; 256], HashMap<char, u8>) {
    let mut is_direct = [false; 256];
    for b in 33u8..=126u8 {
        is_direct[b as usize] = true;
    }
    for b in 161u8..=172u8 {
        is_direct[b as usize] = true;
    }
    for b in 174u8..=255u8 {
        is_direct[b as usize] = true;
    }

    let mut byte_to_char = ['\0'; 256];
    let mut char_to_byte = HashMap::with_capacity(256);
    let mut extra = 0u32;

    for b in 0u16..=255u16 {
        let ch = if is_direct[b as usize] {
            char::from(b as u8)
        } else {
            let c = char::from_u32(256 + extra).unwrap_or('?');
            extra += 1;
            c
        };
        byte_to_char[b as usize] = ch;
        char_to_byte.insert(ch, b as u8);
    }

    (byte_to_char, char_to_byte)
}

/// Lightweight GPT-2 / Qwen2-compatible pre-tokenizer splitting words (with optional leading space),
/// individual digits, newlines, and punctuation runs cleanly without requiring regex/C++ engines.
fn pretokenize_chunks(text: &str) -> Vec<&str> {
    let mut chunks = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let start = i;
        let ch = text[i..].chars().next().unwrap();

        if ch == '\r' || ch == '\n' {
            i += ch.len_utf8();
            while i < bytes.len() {
                let c = text[i..].chars().next().unwrap();
                if c == '\r' || c == '\n' {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
            chunks.push(&text[start..i]);
        } else if ch == ' ' {
            let next_i = i + 1;
            if next_i < bytes.len() {
                let next_ch = text[next_i..].chars().next().unwrap();
                if next_ch.is_alphabetic() {
                    i = next_i;
                    while i < bytes.len() {
                        let c = text[i..].chars().next().unwrap();
                        if c.is_alphabetic() {
                            i += c.len_utf8();
                        } else {
                            break;
                        }
                    }
                    chunks.push(&text[start..i]);
                    continue;
                }
                if !next_ch.is_whitespace() && !next_ch.is_ascii_digit() {
                    i = next_i + next_ch.len_utf8();
                    chunks.push(&text[start..i]);
                    continue;
                }
            }
            i = next_i;
            while i < bytes.len() && bytes[i] == b' ' {
                i += 1;
            }
            chunks.push(&text[start..i]);
        } else if ch.is_alphabetic() {
            i += ch.len_utf8();
            while i < bytes.len() {
                let c = text[i..].chars().next().unwrap();
                if c.is_alphabetic() {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
            chunks.push(&text[start..i]);
        } else if ch.is_ascii_digit() {
            i += 1;
            chunks.push(&text[start..i]);
        } else {
            i += ch.len_utf8();
            chunks.push(&text[start..i]);
        }
    }

    chunks
}

struct LoadedLocalLlm {
    preset: BuiltInModelPreset,
    model: ModelWeights,
    tokenizer: GgufBpeTokenizer,
}

static LOCAL_LLM: OnceLock<Mutex<Option<LoadedLocalLlm>>> = OnceLock::new();

pub fn unload_local_llm() {
    if let Some(lock) = LOCAL_LLM.get() {
        if let Ok(mut guard) = lock.lock() {
            *guard = None;
        }
    }
}

/// Ensures the requested preset weights are loaded in memory (cached across calls).
pub fn ensure_model_loaded(preset: BuiltInModelPreset, model_path: &Path) -> Result<(), String> {
    if is_cancelled() {
        return Err(CANCELLED_ERR.to_string());
    }
    if !model_path.exists() {
        return Err(
            "Download eerst eenmalig de schrijfhulp via 'Schrijfhulp' rechtsboven.".to_string(),
        );
    }

    let lock = LOCAL_LLM.get_or_init(|| Mutex::new(None));
    let mut guard = lock
        .lock()
        .map_err(|_| "De schrijfhulp is momenteel al bezig. Wacht even tot hij klaar is.".to_string())?;

    let needs_load = match guard.as_ref() {
        Some(loaded) => loaded.preset != preset,
        None => true,
    };

    if needs_load {
        *guard = None;
        let mut file = File::open(model_path)
            .map_err(|_| "Kon het bestand van de schrijfhulp niet openen.".to_string())?;
        let ct = gguf_file::Content::read(&mut file)
            .map_err(|_| "Het bestand van de schrijfhulp lijkt beschadigd. Download het even opnieuw via Instellingen.".to_string())?;
        if is_cancelled() {
            return Err(CANCELLED_ERR.to_string());
        }
        let tokenizer = GgufBpeTokenizer::from_gguf(&ct)?;
        let model = ModelWeights::from_gguf(ct, &mut file, &Device::Cpu)
            .map_err(|_| "Kon de schrijfhulp niet starten op je computer.".to_string())?;
        *guard = Some(LoadedLocalLlm {
            preset,
            model,
            tokenizer,
        });
    }

    Ok(())
}

/// Runs fast, cancellable, chunked-prefill Qwen 2.5 inference directly inside Guideslide.exe.
/// Checks `is_cancelled()` between every 32-token prefill chunk and every generated token,
/// enforces a hard wall-clock `max_duration`, and invokes `on_progress(0.0..=1.0)` continuously.
pub fn run_inprocess_qwen_chat_streaming(
    preset: BuiltInModelPreset,
    model_path: &Path,
    system_prompt: &str,
    user_prompt: &str,
    assistant_prefix: &str,
    max_new_tokens: usize,
    max_duration: Duration,
    mut should_stop_early: impl FnMut(&str) -> bool,
    mut on_progress: impl FnMut(f32),
) -> Result<String, String> {
    ensure_model_loaded(preset, model_path)?;

    let lock = LOCAL_LLM.get_or_init(|| Mutex::new(None));
    let mut guard = lock
        .lock()
        .map_err(|_| "De schrijfhulp is momenteel al bezig. Wacht even tot hij klaar is.".to_string())?;

    let loaded = guard
        .as_mut()
        .ok_or_else(|| "Kon de schrijfhulp niet starten op je computer.".to_string())?;
    loaded.model.clear_kv_cache();

    let prompt_tokens = loaded
        .tokenizer
        .encode_qwen_chat(system_prompt, user_prompt, assistant_prefix);
    if prompt_tokens.is_empty() {
        return Err("Kon geen tekst voorbereiden voor de schrijfhulp.".to_string());
    }

    let call_start = Instant::now();

    // Chunked prefill (32 tokens per chunk) so cancel button responds in <300ms even during prefill
    let prompt_len = prompt_tokens.len();
    let chunk_size = 32usize;
    let mut pos = 0usize;
    let mut logits: Option<Tensor> = None;

    while pos < prompt_len {
        if is_cancelled() {
            return Err(CANCELLED_ERR.to_string());
        }
        if call_start.elapsed() > max_duration {
            return Err("De schrijfhulp duurde te lang bij het verwerken van deze stap.".to_string());
        }
        let end = (pos + chunk_size).min(prompt_len);
        let chunk = &prompt_tokens[pos..end];
        let input = Tensor::new(chunk, &Device::Cpu)
            .and_then(|t| t.unsqueeze(0))
            .map_err(|_| "Kon de invoer niet verwerken.".to_string())?;
        let out = loaded
            .model
            .forward(&input, pos)
            .map_err(|_| "De schrijfhulp liep tegen een fout aan tijdens het lezen.".to_string())?;
        logits = Some(out);
        pos = end;
        on_progress(0.25 * (pos as f32 / prompt_len as f32));
    }

    let mut logits = logits.ok_or_else(|| "Lege invoer voor de schrijfhulp.".to_string())?;
    let mut generated: Vec<u32> = Vec::with_capacity(max_new_tokens.min(256));
    // Gentle anti-loop penalty only (too high >1.08 suppresses valid repeated Dutch nouns like 'factuur'!)
    let repeat_window = 20usize;
    let repeat_penalty = 1.03f32;

    for step_idx in 0..max_new_tokens {
        if is_cancelled() {
            return Err(CANCELLED_ERR.to_string());
        }
        if call_start.elapsed() > max_duration {
            break;
        }

        let next_token = sample_greedy_with_repeat_penalty(
            &logits,
            &generated,
            repeat_window,
            repeat_penalty,
        )?;
        if next_token == loaded.tokenizer.im_end_id || next_token == loaded.tokenizer.eos_id {
            break;
        }
        generated.push(next_token);

        if step_idx % 3 == 2 {
            let frac = 0.25 + 0.75 * ((step_idx + 1) as f32 / max_new_tokens.max(1) as f32);
            on_progress(frac.min(0.98));
        }

        if generated.len() >= 8 && generated.len() % 2 == 0 {
            let partial = format!("{assistant_prefix}{}", loaded.tokenizer.decode_tokens(&generated));
            if should_stop_early(&partial) {
                break;
            }
        }

        if step_idx + 1 >= max_new_tokens {
            break;
        }

        let next_input = Tensor::new(&[next_token], &Device::Cpu)
            .and_then(|t| t.unsqueeze(0))
            .map_err(|_| "Kon het volgende woord niet voorbereiden.".to_string())?;
        logits = loaded
            .model
            .forward(&next_input, pos)
            .map_err(|_| "De schrijfhulp liep tegen een fout aan tijdens het schrijven.".to_string())?;
        pos += 1;
    }

    on_progress(1.0);
    let text = format!("{assistant_prefix}{}", loaded.tokenizer.decode_tokens(&generated));
    Ok(text)
}

fn sample_greedy_with_repeat_penalty(
    logits: &Tensor,
    recent: &[u32],
    window: usize,
    penalty: f32,
) -> Result<u32, String> {
    let flat = logits
        .squeeze(0)
        .and_then(|t| t.to_dtype(candle_core::DType::F32))
        .and_then(|t| t.to_vec1::<f32>())
        .map_err(|_| "Kon het resultaat van de schrijfhulp niet uitlezen.".to_string())?;

    let mut scores = flat;
    let start = recent.len().saturating_sub(window);
    for &tok in &recent[start..] {
        if let Some(v) = scores.get_mut(tok as usize) {
            if *v > 0.0 {
                *v /= penalty;
            } else {
                *v *= penalty;
            }
        }
    }

    let mut best_id = 0u32;
    let mut best_val = f32::NEG_INFINITY;
    for (i, &val) in scores.iter().enumerate() {
        if val > best_val {
            best_val = val;
            best_id = i as u32;
        }
    }
    Ok(best_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpt2_byte_map_roundtrips_dutch_and_euro() {
        let (b2c, c2b) = build_gpt2_byte_maps();
        let sample = "Klik op 'Opslaan' — bedrag € 1.450,00\nVolgende stap: patiënt & ideeën!";
        let mapped: String = sample.as_bytes().iter().map(|&b| b2c[b as usize]).collect();
        let restored: Vec<u8> = mapped.chars().map(|c| c2b[&c]).collect();
        assert_eq!(String::from_utf8(restored).unwrap(), sample);
    }

    #[test]
    fn pretokenizer_keeps_leading_space_with_words() {
        let chunks = pretokenize_chunks("Klik op 'Opslaan' 12\n");
        assert_eq!(chunks, vec!["Klik", " op", " '", "Opslaan", "'", " ", "1", "2", "\n"]);
    }

    #[test]
    fn cancel_flag_roundtrips_cleanly() {
        reset_cancel_flag();
        assert!(!is_cancelled());
        request_cancel();
        assert!(is_cancelled());
        reset_cancel_flag();
        assert!(!is_cancelled());
    }
}
