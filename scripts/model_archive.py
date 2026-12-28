"""建置與訓練共用的模型壓縮設定。"""
import lzma


def compress(stem, raw):
    if stem == "rerank":
        # 依位置的最低兩位與前一個位元組的最高兩位預測重排模型的資料。
        return lzma.compress(raw, filters=[dict(id=lzma.FILTER_LZMA2, preset=6, lc=2, lp=2)])
    return lzma.compress(raw, preset=6)
