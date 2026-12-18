"""Convert an Alethic-300M checkpoint (PyTorch .pt) to a GGUF file llama.cpp can run.

The model is Llama-shaped (RMSNorm, RoPE, GQA, SwiGLU, tied embeddings), so it uses
llama.cpp's "llama" architecture. Two details:
- RoPE: the checkpoint rotates halves (x[:D/2], x[D/2:]); llama.cpp rotates pairs
  (x0,x1),(x2,x3)... so q and k rows are permuted, the same way Hugging Face Llama
  checkpoints are converted.
- Tokenizer: SentencePiece Unigram with byte fallback, stored as an SPM ("llama") vocab.
"""
import sys, numpy as np
sys.path.insert(0, __import__("os").path.dirname(__file__))
import ptload, gguf  # noqa: E401
from sentencepiece import sentencepiece_model_pb2 as pb

CFG = dict(n_layers=24, d_model=1024, n_heads=16, n_kv_heads=4, head_dim=64,
           ffn_hidden=2560, vocab=50000, ctx=4096, theta=10000.0, eps=1e-6)

TEMPLATE = (  # SFT-4's own text protocol; no system prompt was trained
    "{% for m in messages %}"
    "{% if m['role'] == 'user' %}<user>\n{{ m['content'] }}\n</user>\n"
    "{% elif m['role'] == 'assistant' %}<assistant>\n{{ m['content'] }}\n</assistant>\n"
    "{% elif m['role'] == 'tool' %}<result>\n{{ m['content'] }}\n</result>\n{% endif %}"
    "{% endfor %}{% if add_generation_prompt %}<assistant>\n{% endif %}")


def permute(w, n_head):
    """Halves layout -> pairs layout for the rows of q_proj / k_proj."""
    return (w.reshape(n_head, 2, w.shape[0] // n_head // 2, *w.shape[1:])
             .swapaxes(1, 2).reshape(w.shape))


def main(pt, tok, out, name="Alethic SFT-4"):
    c = CFG
    ck = ptload.load(pt)
    st = ck["model"] if "model" in ck else ck
    w = gguf.GGUFWriter(out, "llama")
    w.add_name(name)
    w.add_context_length(c["ctx"]); w.add_embedding_length(c["d_model"])
    w.add_block_count(c["n_layers"]); w.add_feed_forward_length(c["ffn_hidden"])
    w.add_head_count(c["n_heads"]); w.add_head_count_kv(c["n_kv_heads"])
    w.add_rope_dimension_count(c["head_dim"]); w.add_rope_freq_base(c["theta"])
    w.add_layer_norm_rms_eps(c["eps"]); w.add_vocab_size(c["vocab"])
    w.add_file_type(gguf.LlamaFileType.ALL_F32)

    m = pb.ModelProto(); m.ParseFromString(open(tok, "rb").read())
    TT = gguf.TokenType
    kind = {1: TT.NORMAL, 2: TT.UNKNOWN, 3: TT.CONTROL, 4: TT.USER_DEFINED, 5: TT.UNUSED, 6: TT.BYTE}
    w.add_tokenizer_model("llama"); w.add_tokenizer_pre("default")
    w.add_token_list([p.piece.encode() for p in m.pieces])
    w.add_token_scores([p.score for p in m.pieces])
    w.add_token_types([kind[p.type] for p in m.pieces])
    t = m.trainer_spec
    w.add_unk_token_id(t.unk_id); w.add_bos_token_id(t.bos_id); w.add_eos_token_id(t.eos_id)
    w.add_pad_token_id(t.pad_id)
    w.add_add_bos_token(False); w.add_add_eos_token(False)
    w.add_add_space_prefix(m.normalizer_spec.add_dummy_prefix)
    w.add_chat_template(TEMPLATE)

    def put(gname, arr):
        w.add_tensor(gname, np.ascontiguousarray(arr, dtype=np.float32))

    put("token_embd.weight", st["tok_emb.weight"])
    for i in range(c["n_layers"]):
        p = f"blocks.{i}."
        put(f"blk.{i}.attn_norm.weight", st[p + "norm1.weight"])
        put(f"blk.{i}.attn_q.weight", permute(st[p + "attn.q_proj.weight"], c["n_heads"]))
        put(f"blk.{i}.attn_k.weight", permute(st[p + "attn.k_proj.weight"], c["n_kv_heads"]))
        put(f"blk.{i}.attn_v.weight", st[p + "attn.v_proj.weight"])
        put(f"blk.{i}.attn_output.weight", st[p + "attn.o_proj.weight"])
        put(f"blk.{i}.ffn_norm.weight", st[p + "norm2.weight"])
        put(f"blk.{i}.ffn_gate.weight", st[p + "ffn.gate.weight"])
        put(f"blk.{i}.ffn_up.weight", st[p + "ffn.up.weight"])
        put(f"blk.{i}.ffn_down.weight", st[p + "ffn.down.weight"])
    put("output_norm.weight", st["norm.weight"])
    used = {"tok_emb.weight", "norm.weight"} | {k for k in st if k.startswith("blocks.")}
    assert used == set(st), set(st) - used
    w.write_header_to_file(); w.write_kv_data_to_file(); w.write_tensors_to_file(); w.close()
    print("wrote", out)


def export_vocab(tok, out):
    """The tokenizer for aiosd: [piece, score, type] per id (type as in SentencePiece:
    1 normal, 2 unknown, 3 control, 4 user defined, 5 unused, 6 byte)."""
    import json
    m = pb.ModelProto(); m.ParseFromString(open(tok, "rb").read())
    assert m.trainer_spec.model_type == 1 and m.trainer_spec.byte_fallback
    data = {"format": 1, "model": "unigram", "unk_id": m.trainer_spec.unk_id,
            "eos_id": m.trainer_spec.eos_id,
            "pieces": [[p.piece, p.score, p.type] for p in m.pieces]}
    with open(out, "w", encoding="utf-8") as f:
        json.dump(data, f, ensure_ascii=False, separators=(",", ":"))
    print("wrote", out)


if __name__ == "__main__":
    if sys.argv[1] == "vocab":
        export_vocab(*sys.argv[2:4])
    else:
        main(*sys.argv[1:4])
