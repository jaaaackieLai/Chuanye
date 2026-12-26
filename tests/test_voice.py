"""語音模型的測試：辨識 tests/voice/*.wav，和 expected.txt 逐字比對。用法：python tests/test_voice.py [vulkan|cpu|auto]
auto 和產品的做法相同；有 Vulkan 驅動程式時，結果一定要來自 Vulkan，不能是失敗後改用的 CPU。
需要 build/voice_tool.exe，語音模型的位置由 CHUANYE_VOICE_DIR 指定。"""
import ctypes, pathlib, subprocess, sys
ROOT = pathlib.Path(__file__).resolve().parent.parent; D = ROOT / "tests/voice"

def vulkan():
    """System32 有 Vulkan loader，表示顯示卡驅動程式支援 Vulkan。和 speech.rs 分開檢查，所以 Vulkan 默默失敗時也會發現"""
    try: ctypes.WinDLL("vulkan-1.dll", winmode=0x800); return True      # 0x800：只從 System32 載入
    except OSError: return False

kind = sys.argv[1] if len(sys.argv) > 1 else "auto"
wavs = sorted(D.glob("tw*.wav")); want = (D / "expected.txt").read_text("utf-8").split("\n")[:len(wavs)]
r = subprocess.run([ROOT / "build/voice_tool.exe", "transcribe", kind, *wavs], capture_output=True, encoding="utf-8")
print(r.stderr); backend, *got = r.stdout.splitlines() or [""]
model = "Chuanye-voice.gguf"
if f"語音模型：{model}" not in r.stderr.splitlines(): sys.exit(f"FAIL 應載入 {model}")
print("後端：", backend); bad = [(w.name, g, x) for w, g, x in zip(wavs, got, want) if g != x]
for name, g, x in bad: print(f"FAIL {name}\n  結果 {g}\n  預期 {x}")
expected = kind if kind != "auto" else "vulkan" if vulkan() else None      # 沒有 Vulkan 時，CPU 是正常的結果
if expected and backend.lower() != expected: sys.exit(f"FAIL 後端應該是 {expected}")
sys.exit(bool(bad) or len(got) != len(wavs) or r.returncode != 0)
