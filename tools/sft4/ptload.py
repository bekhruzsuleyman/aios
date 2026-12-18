"""Read a PyTorch .pt checkpoint (zip format) into numpy arrays without torch."""
import pickle, zipfile, numpy as np

DT = {"BFloat16Storage": ("bf16", 2), "FloatStorage": (np.float32, 4), "HalfStorage": (np.float16, 2),
      "LongStorage": (np.int64, 8), "IntStorage": (np.int32, 4)}

class _Storage:
    def __init__(self, kind): self.kind = kind

def load(path):
    z = zipfile.ZipFile(path)
    root = z.namelist()[0].split("/")[0]
    cache = {}

    def storage(key, kind):
        if key not in cache:
            raw = z.read(f"{root}/data/{key}")
            dt, _ = DT[kind]
            if dt == "bf16":
                u = np.frombuffer(raw, dtype=np.uint16).astype(np.uint32) << 16
                cache[key] = u.view(np.float32)
            else:
                cache[key] = np.frombuffer(raw, dtype=dt)
        return cache[key]

    def rebuild(st, offset, size, stride, *rest):
        flat = st
        n = int(np.prod(size)) if size else 1
        if size and list(stride) != list(np.cumprod((list(size)[1:] + [1])[::-1])[::-1]):
            raise ValueError("non-contiguous tensor")
        return flat[offset:offset + n].reshape(size)

    class U(pickle.Unpickler):
        def find_class(self, mod, name):
            if mod == "torch._utils" and name == "_rebuild_tensor_v2":
                return rebuild
            if mod == "torch" and name.endswith("Storage"):
                return name
            if mod == "collections" and name == "OrderedDict":
                import collections; return collections.OrderedDict
            if mod == "torch" and name == "bfloat16":
                return "BFloat16Storage"
            raise pickle.UnpicklingError(f"refusing {mod}.{name}")

        def persistent_load(self, pid):
            _, kind, key, loc, numel = pid
            if not isinstance(kind, str):
                kind = str(kind)
            return storage(key, kind)

    return U(z.open(f"{root}/data.pkl")).load()
