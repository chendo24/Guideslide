use crate::model::BuiltInModelPreset;
use candle_core::quantized::gguf_file::{self, Value as GgufValue};
use candle_core::quantized::{QMatMul, QTensor};
use candle_core::{DType, Device, IndexOp, Module, Result as CandleResult, Tensor};
use candle_nn::Embedding;
use candle_transformers::quantized_nn::RmsNorm;
use candle_transformers::utils::{build_causal_mask, repeat_kv};
use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

/// Sentinel error returned when the user clicks "Annuleren" during download or rewriting.
pub const CANCELLED_ERR: &str = "__GUIDESLIDE_CANCELLED__";

static AI_CANCEL_FLAG: AtomicBool = AtomicBool::new(false);
static THREAD_ENV_INIT: Once = Once::new();

pub fn reset_cancel_flag() {
    AI_CANCEL_FLAG.store(false, Ordering::SeqCst);
}

pub fn request_cancel() {
    AI_CANCEL_FLAG.store(true, Ordering::SeqCst);
}

pub fn is_cancelled() -> bool {
    AI_CANCEL_FLAG.load(Ordering::Relaxed)
}

/// Configure a sensible Candle thread pool size on Windows BEFORE the first Candle call
/// so hybrid E-cores don't cause spin-barrier convoying and WebView2 keeps 1 core responsive.
fn configure_candle_threads_once() {
    THREAD_ENV_INIT.call_once(|| {
        if std::env::var_os("CANDLE_NUM_THREADS").is_none()
            && std::env::var_os("RAYON_NUM_THREADS").is_none()
        {
            let logical = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4);
            // Physical cores ≈ logical / 2 on SMT CPUs; cap at 8 to prevent spin-barrier overhead
            let physical_est = (logical / 2).max(2);
            let target = physical_est.saturating_sub(1).clamp(2, 8);
            std::env::set_var("CANDLE_NUM_THREADS", target.to_string());
        }
    });
}

/// Result of one in-process generation call.
#[derive(Debug, Clone)]
pub struct GenerationOutcome {
    pub text: String,
    pub timed_out: bool,
    pub hit_token_limit: bool,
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
    pub endoftext_id: u32,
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
        let endoftext_id = token_to_id.get("<|endoftext|>").copied().unwrap_or(151643);

        Ok(Self {
            id_to_token,
            token_to_id,
            merges,
            byte_to_char,
            char_to_byte,
            im_start_id,
            im_end_id,
            eos_id,
            endoftext_id,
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

    /// Encodes the reusable system prefix (`<|im_start|>system\n{sys}<|im_end|>\n<|im_start|>user\n`)
    /// separately from the per-step suffix so the KV cache for the system prompt can be computed ONCE
    /// per polish run and restored instantaneously for every step!
    pub fn encode_qwen_chat_parts(
        &self,
        system_prompt: &str,
        user_prompt: &str,
        assistant_prefix: &str,
    ) -> (Vec<u32>, Vec<u32>) {
        let nl = self.encode_text("\n");
        let mut prefix = Vec::with_capacity(128);
        prefix.push(self.im_start_id);
        prefix.extend(self.encode_text("system\n"));
        prefix.extend(self.encode_text(system_prompt));
        prefix.push(self.im_end_id);
        prefix.extend(&nl);
        prefix.push(self.im_start_id);
        prefix.extend(self.encode_text("user\n"));

        let mut suffix = Vec::with_capacity(128);
        suffix.extend(self.encode_text(user_prompt));
        suffix.push(self.im_end_id);
        suffix.extend(&nl);
        suffix.push(self.im_start_id);
        suffix.extend(self.encode_text("assistant\n"));
        if !assistant_prefix.is_empty() {
            suffix.extend(self.encode_text(assistant_prefix));
        }

        (prefix, suffix)
    }

    pub fn decode_tokens(&self, tokens: &[u32]) -> String {
        let mut raw_bytes = Vec::with_capacity(tokens.len() * 4);
        for &id in tokens {
            if id == self.im_start_id
                || id == self.im_end_id
                || id == self.eos_id
                || id == self.endoftext_id
            {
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

// ============================================================================
// High-Performance Local Qwen2 Quantized Runtime
// - On-the-fly quantized embeddings (saves 1.25 GB RAM on 3B, 933 MB on 1.5B!)
// - Prefix KV-cache snapshot & restore (prefills system prompt ONCE per manual!)
// - Skips 311M-param LM-head matmul on intermediate prefill chunks
// - Layer-by-layer cancellation during GGUF loading
// - Works natively with Q4_K_M repack_x86 AVX2/AVX-VNNI/AVX-512-VNNI kernels
// ============================================================================

struct QwenMlp {
    feed_forward_w1: QMatMul,
    feed_forward_w2: QMatMul,
    feed_forward_w3: QMatMul,
}

impl QwenMlp {
    fn forward(&self, xs: &Tensor) -> CandleResult<Tensor> {
        let w1 = self.feed_forward_w1.forward(xs)?;
        let w3 = self.feed_forward_w3.forward(xs)?;
        self.feed_forward_w2
            .forward(&(candle_nn::ops::silu(&w1)? * w3)?)
    }
}

struct QwenLayer {
    attention_wq: QMatMul,
    attention_wk: QMatMul,
    attention_wv: QMatMul,
    attention_bq: Tensor,
    attention_bk: Tensor,
    attention_bv: Tensor,
    attention_wo: QMatMul,
    attention_norm: RmsNorm,
    mlp: QwenMlp,
    ffn_norm: RmsNorm,
    n_head: usize,
    n_kv_head: usize,
    head_dim: usize,
    cos: Tensor,
    sin: Tensor,
    neg_inf: Tensor,
    kv_cache: Option<(Tensor, Tensor)>,
}

fn masked_fill(on_false: &Tensor, mask: &Tensor, on_true: &Tensor) -> CandleResult<Tensor> {
    let shape = mask.shape();
    mask.where_cond(&on_true.broadcast_as(shape.dims())?, on_false)
}

impl QwenLayer {
    fn apply_rotary_emb(&self, x: &Tensor, index_pos: usize) -> CandleResult<Tensor> {
        let (_b_sz, _n_head, seq_len, _n_embd) = x.dims4()?;
        let cos = self.cos.narrow(0, index_pos, seq_len)?;
        let sin = self.sin.narrow(0, index_pos, seq_len)?;
        candle_nn::rotary_emb::rope(&x.contiguous()?, &cos, &sin)
    }

    fn forward_attn(
        &mut self,
        x: &Tensor,
        mask: Option<&Tensor>,
        index_pos: usize,
    ) -> CandleResult<Tensor> {
        let (b_sz, seq_len, n_embd) = x.dims3()?;

        let q = self.attention_wq.forward(x)?.broadcast_add(&self.attention_bq)?;
        let k = self.attention_wk.forward(x)?.broadcast_add(&self.attention_bk)?;
        let v = self.attention_wv.forward(x)?.broadcast_add(&self.attention_bv)?;

        let q = q
            .reshape((b_sz, seq_len, self.n_head, self.head_dim))?
            .transpose(1, 2)?
            .contiguous()?;
        let k = k
            .reshape((b_sz, seq_len, self.n_kv_head, self.head_dim))?
            .transpose(1, 2)?
            .contiguous()?;
        let v = v
            .reshape((b_sz, seq_len, self.n_kv_head, self.head_dim))?
            .transpose(1, 2)?
            .contiguous()?;

        let q = self.apply_rotary_emb(&q, index_pos)?;
        let k = self.apply_rotary_emb(&k, index_pos)?;

        let (k, v) = match &self.kv_cache {
            None => (k, v),
            Some((k_cache, v_cache)) => {
                if index_pos == 0 {
                    (k, v)
                } else {
                    let k = Tensor::cat(&[k_cache, &k], 2)?;
                    let v = Tensor::cat(&[v_cache, &v], 2)?;
                    (k, v)
                }
            }
        };
        self.kv_cache = Some((k.clone(), v.clone()));

        let k = repeat_kv(k, self.n_head / self.n_kv_head)?;
        let v = repeat_kv(v, self.n_head / self.n_kv_head)?;

        let att = (q.matmul(&k.t()?)? / (self.head_dim as f64).sqrt())?;
        let att = match mask {
            None => att,
            Some(mask) => {
                let mask = mask.broadcast_as(att.shape())?;
                masked_fill(&att, &mask, &self.neg_inf)?
            }
        };
        let att = candle_nn::ops::softmax_last_dim(&att)?;
        let y = att.matmul(&v.contiguous()?)?;
        let y = y.transpose(1, 2)?.reshape(&[b_sz, seq_len, n_embd])?;
        self.attention_wo.forward(&y)
    }
}

enum EmbedWeights {
    Quantized(QTensor),
    Dense(Embedding),
}

impl EmbedWeights {
    fn forward(&self, ids: &Tensor) -> CandleResult<Tensor> {
        match self {
            EmbedWeights::Quantized(qt) => qt.embedding(ids),
            EmbedWeights::Dense(emb) => emb.forward(ids),
        }
    }
}

struct LocalQwen2Weights {
    tok_embeddings: EmbedWeights,
    layers: Vec<QwenLayer>,
    norm: RmsNorm,
    output: QMatMul,
    masks: HashMap<(usize, usize), Tensor>,
    max_ctx: usize,
}

fn precompute_freqs_cis(
    head_dim: usize,
    freq_base: f32,
    context_length: usize,
    device: &Device,
) -> CandleResult<(Tensor, Tensor)> {
    // Cap RoPE table to 4096 tokens (our prompts are < 512 tokens) — avoids allocating 32k-row tables
    let capped_ctx = context_length.min(4096);
    let theta: Vec<f32> = (0..head_dim)
        .step_by(2)
        .map(|i| 1f32 / freq_base.powf(i as f32 / head_dim as f32))
        .collect();
    let theta = Tensor::new(theta.as_slice(), device)?;
    let idx_theta = Tensor::arange(0, capped_ctx as u32, device)?
        .to_dtype(DType::F32)?
        .reshape((capped_ctx, 1))?
        .matmul(&theta.reshape((1, theta.elem_count()))?)?;
    Ok((idx_theta.cos()?, idx_theta.sin()?))
}

impl LocalQwen2Weights {
    fn from_gguf<R: std::io::Seek + std::io::Read>(
        ct: &gguf_file::Content,
        reader: &mut R,
        device: &Device,
    ) -> Result<Self, String> {
        let md_u32 = |s: &str| -> Result<usize, String> {
            ct.metadata
                .get(s)
                .ok_or_else(|| format!("Ontbrekend veld {s} in taalbestand."))?
                .to_u32()
                .map(|v| v as usize)
                .map_err(|_| format!("Ongeldig veld {s} in taalbestand."))
        };

        let head_count = md_u32("qwen2.attention.head_count")?;
        let head_count_kv = md_u32("qwen2.attention.head_count_kv")?;
        let embedding_length = md_u32("qwen2.embedding_length")?;
        let context_length = md_u32("qwen2.context_length")?;
        let block_count = md_u32("qwen2.block_count")?;
        if head_count == 0
            || head_count_kv == 0
            || head_count % head_count_kv != 0
            || embedding_length == 0
            || embedding_length % head_count != 0
            || (embedding_length / head_count) % 2 != 0
            || context_length == 0
            || block_count == 0
            || block_count > 256
        {
            return Err("Het taalbestand van de schrijfhulp heeft ongeldige model-dimensies.".to_string());
        }
        let max_ctx = context_length.min(4096);
        let rms_norm_eps = ct
            .metadata
            .get("qwen2.attention.layer_norm_rms_epsilon")
            .and_then(|v| v.to_f32().ok())
            .unwrap_or(1e-6) as f64;
        let rope_freq_base = ct
            .metadata
            .get("qwen2.rope.freq_base")
            .and_then(|m| m.to_f32().ok())
            .unwrap_or(10000f32);

        let head_dim = embedding_length / head_count;
        let neg_inf = Tensor::new(f32::NEG_INFINITY, device)
            .map_err(|_| "Kon de schrijfhulp niet starten op je computer.".to_string())?;

        // Keep token embeddings quantized when hidden % block_size == 0 (saves ~1.25 GB RAM on 3B!)
        let tok_emb_qt = ct
            .tensor(reader, "token_embd.weight", device)
            .map_err(|_| "Kon het taalbestand niet laden.".to_string())?;
        let tok_embeddings = if embedding_length % tok_emb_qt.dtype().block_size() == 0 {
            EmbedWeights::Quantized(tok_emb_qt)
        } else {
            let dense = tok_emb_qt
                .dequantize(device)
                .map_err(|_| "Kon de schrijfhulp niet starten op je computer.".to_string())?;
            EmbedWeights::Dense(Embedding::new(dense, embedding_length))
        };

        let norm = ct
            .tensor(reader, "output_norm.weight", device)
            .and_then(|t| RmsNorm::from_qtensor(t, rms_norm_eps))
            .map_err(|_| "Kon de schrijfhulp niet starten op je computer.".to_string())?;

        let output = match ct.tensor(reader, "output.weight", device) {
            Ok(v) => QMatMul::from_qtensor(v),
            Err(_) => ct
                .tensor(reader, "token_embd.weight", device)
                .and_then(QMatMul::from_qtensor),
        }
        .map_err(|_| "Kon de schrijfhulp niet starten op je computer.".to_string())?;

        let (cos, sin) = precompute_freqs_cis(head_dim, rope_freq_base, context_length, device)
            .map_err(|_| "Kon de schrijfhulp niet starten op je computer.".to_string())?;

        let mut layers = Vec::with_capacity(block_count);
        for layer_idx in 0..block_count {
            if is_cancelled() {
                return Err(CANCELLED_ERR.to_string());
            }
            let prefix = format!("blk.{layer_idx}");
            let load_q = |name: &str, r: &mut R| -> Result<QMatMul, String> {
                ct.tensor(r, name, device)
                    .and_then(QMatMul::from_qtensor)
                    .map_err(|_| "Kon een laag van de schrijfhulp niet laden.".to_string())
            };
            let load_d = |name: &str, r: &mut R| -> Result<Tensor, String> {
                ct.tensor(r, name, device)
                    .and_then(|t| t.dequantize(device))
                    .map_err(|_| "Kon een laag van de schrijfhulp niet laden.".to_string())
            };

            let attention_wq = load_q(&format!("{prefix}.attn_q.weight"), reader)?;
            let attention_wk = load_q(&format!("{prefix}.attn_k.weight"), reader)?;
            let attention_wv = load_q(&format!("{prefix}.attn_v.weight"), reader)?;
            let attention_bq = load_d(&format!("{prefix}.attn_q.bias"), reader)?;
            let attention_bk = load_d(&format!("{prefix}.attn_k.bias"), reader)?;
            let attention_bv = load_d(&format!("{prefix}.attn_v.bias"), reader)?;
            let attention_wo = load_q(&format!("{prefix}.attn_output.weight"), reader)?;

            let mlp = QwenMlp {
                feed_forward_w1: load_q(&format!("{prefix}.ffn_gate.weight"), reader)?,
                feed_forward_w2: load_q(&format!("{prefix}.ffn_down.weight"), reader)?,
                feed_forward_w3: load_q(&format!("{prefix}.ffn_up.weight"), reader)?,
            };

            let attention_norm = ct
                .tensor(reader, &format!("{prefix}.attn_norm.weight"), device)
                .and_then(|t| RmsNorm::from_qtensor(t, rms_norm_eps))
                .map_err(|_| "Kon een laag van de schrijfhulp niet laden.".to_string())?;
            let ffn_norm = ct
                .tensor(reader, &format!("{prefix}.ffn_norm.weight"), device)
                .and_then(|t| RmsNorm::from_qtensor(t, rms_norm_eps))
                .map_err(|_| "Kon een laag van de schrijfhulp niet laden.".to_string())?;

            layers.push(QwenLayer {
                attention_wq,
                attention_wk,
                attention_wv,
                attention_bq,
                attention_bk,
                attention_bv,
                attention_wo,
                attention_norm,
                mlp,
                ffn_norm,
                n_head: head_count,
                n_kv_head: head_count_kv,
                head_dim,
                cos: cos.clone(),
                sin: sin.clone(),
                neg_inf: neg_inf.clone(),
                kv_cache: None,
            });
        }

        Ok(Self {
            tok_embeddings,
            layers,
            norm,
            output,
            masks: HashMap::new(),
            max_ctx,
        })
    }

    fn mask(&mut self, seq_len: usize, index_pos: usize, device: &Device) -> CandleResult<Tensor> {
        let kv_len = index_pos + seq_len;
        if let Some(mask) = self.masks.get(&(seq_len, kv_len)) {
            Ok(mask.clone())
        } else {
            let mask = build_causal_mask(seq_len, index_pos, device)?;
            // Keep mask cache bounded so varied prompt lengths never accumulate indefinitely
            if self.masks.len() > 64 {
                self.masks.clear();
            }
            self.masks.insert((seq_len, kv_len), mask.clone());
            Ok(mask)
        }
    }

    fn clear_kv_cache(&mut self) {
        for layer in self.layers.iter_mut() {
            layer.kv_cache = None;
        }
    }

    fn snapshot_kv_cache(&self) -> Vec<Option<(Tensor, Tensor)>> {
        self.layers.iter().map(|l| l.kv_cache.clone()).collect()
    }

    fn restore_kv_cache(&mut self, snapshot: &[Option<(Tensor, Tensor)>]) {
        for (layer, saved) in self.layers.iter_mut().zip(snapshot.iter()) {
            layer.kv_cache = saved.clone();
        }
    }

    /// Runs transformer layers; skips the expensive 311M-param LM-head when `compute_logits == false`!
    fn forward(
        &mut self,
        x: &Tensor,
        index_pos: usize,
        compute_logits: bool,
    ) -> CandleResult<Option<Tensor>> {
        let (_b_sz, seq_len) = x.dims2()?;
        let mask = if seq_len == 1 {
            None
        } else {
            Some(self.mask(seq_len, index_pos, x.device())?)
        };
        let mut layer_in = self.tok_embeddings.forward(x)?;
        for layer in self.layers.iter_mut() {
            if is_cancelled() {
                return Err(candle_core::Error::Msg(CANCELLED_ERR.to_string()));
            }
            let x = layer_in;
            let residual = &x;
            let x = layer.attention_norm.forward(&x)?;
            let attn = layer.forward_attn(&x, mask.as_ref(), index_pos)?;
            let x = (attn + residual)?;

            let residual = &x;
            let x = layer.ffn_norm.forward(&x)?;
            let x = layer.mlp.forward(&x)?;
            let x = (x + residual)?;
            layer_in = x;
        }
        if !compute_logits {
            return Ok(None);
        }
        let x = self.norm.forward(&layer_in)?;
        let x = x.i((.., seq_len - 1, ..))?;
        Ok(Some(self.output.forward(&x)?))
    }
}

struct LoadedLocalLlm {
    preset: BuiltInModelPreset,
    device: Device,
    model: LocalQwen2Weights,
    tokenizer: GgufBpeTokenizer,
    cached_prefix_tokens: Vec<u32>,
    cached_prefix_kv: Vec<Option<(Tensor, Tensor)>>,
}

/// Runs multi-threaded SIMD CPU inference on Windows.
fn preferred_inference_device() -> Device {
    Device::Cpu
}

pub fn active_backend_label() -> &'static str {
    "CPU (SIMD)"
}

static LOCAL_LLM: OnceLock<Mutex<Option<LoadedLocalLlm>>> = OnceLock::new();

fn lock_llm_recovering() -> std::sync::MutexGuard<'static, Option<LoadedLocalLlm>> {
    let lock = LOCAL_LLM.get_or_init(|| Mutex::new(None));
    match lock.lock() {
        Ok(g) => g,
        Err(poisoned) => {
            // Recover cleanly from any prior panic instead of permanently bricking AI!
            let mut g = poisoned.into_inner();
            *g = None;
            g
        }
    }
}

/// Non-blocking unload used on window close so the UI thread NEVER stalls waiting on a worker.
pub fn unload_local_llm_nonblocking() {
    if let Some(lock) = LOCAL_LLM.get() {
        if let Ok(mut guard) = lock.try_lock() {
            *guard = None;
        }
    }
}

/// Unloads cached model if it matches `preset` (e.g. before deleting the model file from disk).
pub fn unload_preset_if_loaded(preset: BuiltInModelPreset) {
    let mut guard = lock_llm_recovering();
    if guard.as_ref().is_some_and(|l| l.preset == preset) {
        *guard = None;
    }
}

/// Ensures the requested preset weights are loaded & pre-warmed in memory (cached across calls).
/// Pre-warming runs 1 dummy token so Candle's one-time `repack_x86` SIMD tile packing happens
/// right here during startup rather than eating into Step 1's timeout!
pub fn ensure_model_loaded(preset: BuiltInModelPreset, model_path: &Path) -> Result<(), String> {
    configure_candle_threads_once();
    if is_cancelled() {
        return Err(CANCELLED_ERR.to_string());
    }
    if !model_path.exists() {
        return Err(
            "Download eerst eenmalig de schrijfhulp via 'Schrijfhulp' rechtsboven.".to_string(),
        );
    }

    let mut guard = lock_llm_recovering();
    let needs_load = match guard.as_ref() {
        Some(loaded) => loaded.preset != preset,
        None => true,
    };

    if needs_load {
        *guard = None;
        let file = File::open(model_path)
            .map_err(|_| "Kon het bestand van de schrijfhulp niet openen.".to_string())?;
        // Buffered reader avoids ~910,000 tiny Windows read syscalls on Qwen's GGUF metadata!
        let mut reader = BufReader::with_capacity(256 * 1024, file);
        let ct = gguf_file::Content::read(&mut reader).map_err(|_| {
            "Het bestand van de schrijfhulp lijkt beschadigd. Download het even opnieuw via Instellingen."
                .to_string()
        })?;
        if is_cancelled() {
            return Err(CANCELLED_ERR.to_string());
        }
        let tokenizer = GgufBpeTokenizer::from_gguf(&ct)?;
        let device = preferred_inference_device();
        let mut model = LocalQwen2Weights::from_gguf(&ct, &mut reader, &device)?;
        if is_cancelled() {
            return Err(CANCELLED_ERR.to_string());
        }

        // Pre-warm Q4_K_M SIMD kernels once during startup (2 tokens + logits).
        if let Ok(warm) = Tensor::new(&[tokenizer.im_start_id, tokenizer.eos_id], &device)
            .and_then(|t| t.unsqueeze(0))
        {
            let _ = model.forward(&warm, 0, true);
        }
        model.clear_kv_cache();

        *guard = Some(LoadedLocalLlm {
            preset,
            device,
            model,
            tokenizer,
            cached_prefix_tokens: Vec::new(),
            cached_prefix_kv: Vec::new(),
        });
    }

    Ok(())
}

/// Runs fast, cancellable, prefix-KV-cached Qwen 2.5 inference directly inside Guideslide.exe.
/// - Reuses cached system-prompt KV state across steps (~70% less prefill work per step!)
/// - Skips intermediate `lm_head` matmuls during chunked prefill
/// - Returns `GenerationOutcome { text, timed_out }` instead of crashing the whole manual on a slow step!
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
) -> Result<GenerationOutcome, String> {
    ensure_model_loaded(preset, model_path)?;

    let mut guard = lock_llm_recovering();
    let loaded = guard
        .as_mut()
        .ok_or_else(|| "Kon de schrijfhulp niet starten op je computer.".to_string())?;

    let (mut prefix_tokens, mut suffix_tokens) = loaded.tokenizer.encode_qwen_chat_parts(
        system_prompt,
        user_prompt,
        assistant_prefix,
    );
    if suffix_tokens.is_empty() {
        return Err("Kon geen tekst voorbereiden voor de schrijfhulp.".to_string());
    }
    let max_ctx = loaded.model.max_ctx;
    // Clamp prompt + generation strictly within the model's RoPE context table (`max_ctx`)!
    let max_prompt = max_ctx.saturating_sub(32).max(16);
    if prefix_tokens.len() + suffix_tokens.len() > max_prompt {
        let keep_prefix = prefix_tokens.len().min(max_prompt / 2);
        prefix_tokens.truncate(keep_prefix);
        let avail_suffix = max_prompt.saturating_sub(prefix_tokens.len()).max(1);
        if suffix_tokens.len() > avail_suffix {
            // Keep the tail of suffix (closing <|im_end|> + assistant prefix!)
            let drop_cnt = suffix_tokens.len() - avail_suffix;
            suffix_tokens.drain(0..drop_cnt);
        }
    }
    let allowed_new_tokens = max_new_tokens.min(
        max_ctx.saturating_sub(prefix_tokens.len() + suffix_tokens.len()),
    );

    let call_start = Instant::now();
    let chunk_size = 48usize;

    // Step 1: Ensure system-prompt prefix KV cache is warm (computed ONCE per manual!)
    let prefix_hit = !prefix_tokens.is_empty()
        && loaded.cached_prefix_tokens == prefix_tokens
        && loaded.cached_prefix_kv.len() == loaded.model.layers.len();

    let mut pos: usize;
    if prefix_hit {
        loaded.model.restore_kv_cache(&loaded.cached_prefix_kv);
        pos = prefix_tokens.len();
        on_progress(0.10);
    } else {
        loaded.model.clear_kv_cache();
        pos = 0;
        let plen = prefix_tokens.len();
        while pos < plen {
            if is_cancelled() {
                return Err(CANCELLED_ERR.to_string());
            }
            if call_start.elapsed() > max_duration {
                loaded.model.clear_kv_cache();
                return Ok(GenerationOutcome {
                    text: String::new(),
                    timed_out: true,
                    hit_token_limit: false,
                });
            }
            let end = (pos + chunk_size).min(plen);
            let chunk = &prefix_tokens[pos..end];
            let input = Tensor::new(chunk, &loaded.device)
                .and_then(|t| t.unsqueeze(0))
                .map_err(|_| "Kon de invoer niet verwerken.".to_string())?;
            loaded.model.forward(&input, pos, false).map_err(|e| {
                if is_cancelled() || e.to_string().contains(CANCELLED_ERR) {
                    CANCELLED_ERR.to_string()
                } else {
                    "De schrijfhulp liep tegen een fout aan tijdens het lezen.".to_string()
                }
            })?;
            pos = end;
            on_progress(0.12 * (pos as f32 / plen.max(1) as f32));
        }
        // Snapshot the reusable system-prompt KV state for all remaining steps!
        loaded.cached_prefix_tokens = prefix_tokens;
        loaded.cached_prefix_kv = loaded.model.snapshot_kv_cache();
    }

    // Step 2: Prefill only the short per-step suffix; compute logits ONLY on the final chunk!
    let slen = suffix_tokens.len();
    let mut s_pos = 0usize;
    let mut logits: Option<Tensor> = None;

    while s_pos < slen {
        if is_cancelled() {
            return Err(CANCELLED_ERR.to_string());
        }
        if call_start.elapsed() > max_duration {
            return Ok(GenerationOutcome {
                text: String::new(),
                timed_out: true,
                hit_token_limit: false,
            });
        }
        let end = (s_pos + chunk_size).min(slen);
        let is_last = end >= slen;
        let chunk = &suffix_tokens[s_pos..end];
        let input = Tensor::new(chunk, &loaded.device)
            .and_then(|t| t.unsqueeze(0))
            .map_err(|_| "Kon de invoer niet verwerken.".to_string())?;
        let out = loaded.model.forward(&input, pos, is_last).map_err(|e| {
            if is_cancelled() || e.to_string().contains(CANCELLED_ERR) {
                CANCELLED_ERR.to_string()
            } else {
                "De schrijfhulp liep tegen een fout aan tijdens het lezen.".to_string()
            }
        })?;
        if is_last {
            logits = out;
        }
        pos += end - s_pos;
        s_pos = end;
        on_progress(0.12 + 0.16 * (s_pos as f32 / slen.max(1) as f32));
    }

    let mut logits = logits.ok_or_else(|| "Lege invoer voor de schrijfhulp.".to_string())?;
    let mut generated: Vec<u32> = Vec::with_capacity(allowed_new_tokens.min(256));
    // Gentle deduplicated anti-loop penalty over a 48-token window (never compounds on common words/quotes!)
    let repeat_window = 48usize;
    let repeat_penalty = 1.05f32;
    let mut timed_out = false;
    let mut finished_cleanly = false;

    for step_idx in 0..allowed_new_tokens {
        if is_cancelled() {
            return Err(CANCELLED_ERR.to_string());
        }
        if call_start.elapsed() > max_duration {
            timed_out = true;
            break;
        }

        let next_token = sample_greedy_with_repeat_penalty(
            &logits,
            &generated,
            repeat_window,
            repeat_penalty,
        )?;
        if next_token == loaded.tokenizer.im_end_id
            || next_token == loaded.tokenizer.eos_id
            || next_token == loaded.tokenizer.endoftext_id
        {
            finished_cleanly = true;
            break;
        }
        generated.push(next_token);

        if step_idx % 3 == 2 {
            let frac = 0.28 + 0.70 * ((step_idx + 1) as f32 / allowed_new_tokens.max(1) as f32);
            on_progress(frac.min(0.98));
        }

        if generated.len() >= 8 && generated.len() % 2 == 0 {
            let partial = format!("{assistant_prefix}{}", loaded.tokenizer.decode_tokens(&generated));
            if should_stop_early(&partial) {
                finished_cleanly = true;
                break;
            }
        }

        if step_idx + 1 >= allowed_new_tokens || pos + 1 >= max_ctx {
            break;
        }

        let next_input = Tensor::new(&[next_token], &loaded.device)
            .and_then(|t| t.unsqueeze(0))
            .map_err(|_| "Kon het volgende woord niet voorbereiden.".to_string())?;
        logits = loaded
            .model
            .forward(&next_input, pos, true)
            .map_err(|e| {
                if is_cancelled() || e.to_string().contains(CANCELLED_ERR) {
                    CANCELLED_ERR.to_string()
                } else {
                    "De schrijfhulp liep tegen een fout aan tijdens het schrijven.".to_string()
                }
            })?
            .ok_or_else(|| "Leeg antwoord van de schrijfhulp.".to_string())?;
        pos += 1;
    }

    on_progress(1.0);
    let text = format!("{assistant_prefix}{}", loaded.tokenizer.decode_tokens(&generated));
    let hit_token_limit = !timed_out && !finished_cleanly && generated.len() >= allowed_new_tokens;
    Ok(GenerationOutcome {
        text,
        timed_out,
        hit_token_limit,
    })
}

fn sample_greedy_with_repeat_penalty(
    logits: &Tensor,
    recent: &[u32],
    window: usize,
    penalty: f32,
) -> Result<u32, String> {
    let flat = logits
        .squeeze(0)
        .and_then(|t| t.to_dtype(DType::F32))
        .and_then(|t| t.to_vec1::<f32>())
        .map_err(|_| "Kon het resultaat van de schrijfhulp niet uitlezen.".to_string())?;
    if flat.is_empty() {
        return Err("Lege uitvoer van het taalmodel.".to_string());
    }

    let mut scores = flat;
    let start = recent.len().saturating_sub(window);
    let mut seen: Vec<u32> = recent[start..].to_vec();
    seen.sort_unstable();
    seen.dedup();
    for tok in seen {
        if let Some(v) = scores.get_mut(tok as usize) {
            if v.is_finite() {
                if *v > 0.0 {
                    *v /= penalty;
                } else {
                    *v *= penalty;
                }
            }
        }
    }

    let mut best_id: Option<u32> = None;
    let mut best_val = f32::NEG_INFINITY;
    for (i, &val) in scores.iter().enumerate() {
        if val.is_finite() && val > best_val {
            best_val = val;
            best_id = Some(i as u32);
        }
    }
    best_id.ok_or_else(|| "Ongeldige berekening in de lokale schrijfhulp (NaN).".to_string())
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
        assert_eq!(
            chunks,
            vec!["Klik", " op", " '", "Opslaan", "'", " ", "1", "2", "\n"]
        );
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
