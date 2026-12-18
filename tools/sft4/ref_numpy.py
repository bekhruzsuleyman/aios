"""The Alethic-300M forward pass in plain numpy, written from alethic/model/*.py, to check the GGUF."""
import sys, json, numpy as np
sys.path.insert(0, __import__("os").path.dirname(__file__))
import ptload

L, D, H, KV, HD, EPS, THETA = 24, 1024, 16, 4, 64, 1e-6, 10000.0

def rms(x, w): return x / np.sqrt((x * x).mean(-1, keepdims=True) + EPS) * w

def rope(x, pos):  # x (h, t, d), halves layout like layers.apply_rope
    inv = 1.0 / THETA ** (np.arange(0, HD, 2, dtype=np.float32) / HD)
    ang = np.outer(pos, inv); ang = np.concatenate([ang, ang], -1)
    rot = np.concatenate([-x[..., HD // 2:], x[..., :HD // 2]], -1)
    return x * np.cos(ang) + rot * np.sin(ang)

def silu(x): return x / (1 + np.exp(-x))

def logits(st, ids):
    t = len(ids); x = st["tok_emb.weight"][ids].astype(np.float64)
    pos = np.arange(t)
    mask = np.triu(np.full((t, t), -np.inf), 1)
    for i in range(L):
        p = f"blocks.{i}."; g = lambda k: st[p + k].astype(np.float64)
        h = rms(x, g("norm1.weight"))
        q = (h @ g("attn.q_proj.weight").T).reshape(t, H, HD).transpose(1, 0, 2)
        k = (h @ g("attn.k_proj.weight").T).reshape(t, KV, HD).transpose(1, 0, 2)
        v = (h @ g("attn.v_proj.weight").T).reshape(t, KV, HD).transpose(1, 0, 2)
        q, k = rope(q, pos), rope(k, pos)
        k, v = np.repeat(k, H // KV, 0), np.repeat(v, H // KV, 0)
        a = q @ k.transpose(0, 2, 1) / np.sqrt(HD) + mask
        a = np.exp(a - a.max(-1, keepdims=True)); a /= a.sum(-1, keepdims=True)
        y = (a @ v).transpose(1, 0, 2).reshape(t, H * HD)
        x = x + y @ g("attn.o_proj.weight").T
        h = rms(x, g("norm2.weight"))
        x = x + (silu(h @ g("ffn.gate.weight").T) * (h @ g("ffn.up.weight").T)) @ g("ffn.down.weight").T
    return rms(x[-1], st["norm.weight"]) @ st["tok_emb.weight"].T.astype(np.float64)

if __name__ == "__main__":
    ck = ptload.load(sys.argv[1]); st = ck["model"]
    ids = json.loads(sys.argv[2]); n = int(sys.argv[3])
    out, first = [], None
    for _ in range(n):
        lg = logits(st, ids + out)
        if first is None: first = lg
        nxt = int(lg.argmax())
        if nxt == 2: break
        out.append(nxt)
    top = np.argsort(-first)[:5]
    print(json.dumps({"tokens": out, "top5": top.tolist(), "top5_logits": first[top].round(4).tolist()}))
