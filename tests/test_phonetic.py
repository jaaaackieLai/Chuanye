"""注音選字實驗的離線測試。"""
import sys
from pathlib import Path
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from phonetic import cases


class Evaluation(unittest.TestCase):
    def test_change_training_checks_individual_final_errors_on_both_splits(self):
        import torch
        from train_change import admissible, impacts

        # 一句少錯兩字，另一句多錯一字。總數改善仍需排除。
        delta = torch.tensor([[-2., 0., -2., 0., -1.], [1., 0., 1., 0., 0.]])
        selected = torch.tensor([[1., 1.], [1., 0.], [0., 0.]])
        stats = selected @ impacts(delta, 1)
        self.assertEqual(admissible(stats, 1).tolist(), [False, True, False])
        self.assertEqual(admissible(stats, 2).tolist(), [False, False, False])
        # 訓練「保留」時，錯字差的方向也要反轉。
        reverse = selected @ impacts(-delta, -1)
        torch.testing.assert_close(stats, reverse)

    def test_model_archives_keep_the_original_model_bytes(self):
        import lzma
        from model_archive import compress
        raw = bytes(range(256)) * 16
        for name in ("model", "english", "rerank"):
            archive = compress(name, raw)
            self.assertEqual(lzma.decompress(archive), raw)
            if name != "rerank":
                self.assertEqual(archive, lzma.compress(raw, preset=6))

    def test_packed_statistics_share_only_equivalent_empty_rows(self):
        import tempfile
        from unittest.mock import patch
        import numpy as np
        import phonetic_pack

        with tempfile.TemporaryDirectory() as tmp, patch.object(phonetic_pack, "OUT", Path(tmp)):
            base = np.zeros((65536, 2), "<f4")
            base[:, 0] = -19.
            base[1:6, 0] = -4.
            base[4, 0] += .0001  # 量化後與第 3 列相同
            base[5, 1] = -.25
            pairs = np.array([1 | 2 << 16, 2 | 3 << 16], "<u8")
            pairs.view("<f4")[1::2] = -2.
            with (Path(tmp)/"pairs.bin").open("wb") as f:
                base.tofile(f)
                pairs.tofile(f)
            np.array([1 << 48 | 2 << 32 | 3 << 16 | 4096], "<u8").tofile(Path(tmp)/"triples.bin")
            buf = phonetic_pack.statistics()

        n, m, _ = map(int, np.frombuffer(buf, "<u4", 3))
        self.assertEqual((n, m), (5, 2))
        ids = np.frombuffer(buf, "<u2", 65536, 12)
        rows = np.frombuffer(buf, "<u4", n+1, 12 + 4*65536)
        scores = np.frombuffer(buf, "<i2", n*2, 12 + 4*65536 + 4*(n+1)).reshape(n, 2)
        self.assertEqual(ids[3], ids[4])
        self.assertEqual(ids[0], ids[65535])
        for c, bounds in enumerate([(0, 0), (0, 1), (1, 2), (2, 2), (2, 2), (2, 2)]):
            i = int(ids[c])
            self.assertEqual(tuple(rows[i:i+2]), bounds)
            self.assertEqual(tuple(scores[i]), tuple(np.rint(base[c]*1024)))

    def test_term_training_alternatives_share_a_reading_including_tone(self):
        from lexicon import base_dictionary
        from train_term_context import CONTRAST, PATTERNS
        dictionary = base_dictionary()
        for line in PATTERNS.strip().splitlines() + CONTRAST.strip().splitlines():
            _, _, good, alternatives, _ = line.split("|")
            for other in alternatives.split():
                for a, b in zip(good, other, strict=True):
                    if a != b:
                        self.assertTrue(set(dictionary.readings_of(a)).intersection(dictionary.readings_of(b)),
                                        f"{good} / {other}")

    def test_split_and_whole_input_count_as_one_source(self):
        from phonetic_report import by_source
        data = list(cases(["他再來\tㄊㄚ ㄗㄞˋ ㄌㄞˊ", "再來\tㄗㄞˋ ㄌㄞˊ\t他", "再來\tㄗㄞˋ ㄌㄞˊ\t我"]))
        old = [dict(whole=row[-1], seq=row) for row in (["他", "他再", "他在來"], ["再", "在來"], ["再", "再來"])]
        new = [dict(whole=row[-1], seq=row) for row in (["他", "他再", "他再來"], ["再", "再來"], ["再", "在來"])]
        result = by_source(data, old, new)
        self.assertEqual(result["sources"], 2)
        for key in ("err", "bad", "prefix_errors"):
            self.assertEqual(result[key], dict(better=1, worse=1, tied=0))
        with self.assertRaises(ValueError):
            by_source(data, old, new[:-1])

    def test_training_commands_report_missing_vocabulary(self):
        import tempfile
        from unittest.mock import patch
        import phonetic
        from phonetic_domain import generate
        from phonetic_particle import train

        with tempfile.TemporaryDirectory() as tmp, patch.object(phonetic, "OUT", Path(tmp)):
            for command in (generate, train):
                with self.subTest(command=command.__module__):
                    with self.assertRaises(FileNotFoundError) as error:
                        command()
                    self.assertEqual(Path(error.exception.filename), Path(tmp) / "vocab.json")

    def test_extra_training_pairs_exclude_reference_sentences(self):
        from phonetic_usage import prepare
        examples = [("朋友玩得真好", "朋友玩的真好"), ("走得有點慢", "走的有點慢"),
                    ("我們玩得開心", "我們玩的開心"), ("好好休息", "好好休息")]
        self.assertEqual(prepare(examples, ["走得有點慢", "我們玩的開心"]), [examples[0]])

    def test_export_preserves_the_empty_character_embedding(self):
        from phonetic_net import Predictor
        from phonetic_pack import input_embeddings
        import torch
        net = Predictor(dict(sounds=["", "|", "ㄋㄧˇ"], chars=["", "|", "你"], candidates=[[], [], [2]]))
        with torch.no_grad():
            net.char.weight[0].fill_(0.25)
        actual = input_embeddings(net)
        self.assertTrue(torch.allclose(actual[2], net.sound.weight[2] + net.context(net.char.weight[0])))
        self.assertTrue(torch.equal(actual[0], net.sound.weight[0]))

    def test_lexicon_pairs_stay_with_related_readings(self):
        from phonetic_lexicon import partition
        words = [dict(word=f"詞{i}", readings=[f"音{i//2}"]) for i in range(100)]
        train, test = partition(words)
        self.assertTrue(train and test)
        self.assertEqual(len(train)+len(test), len(words))
        self.assertTrue({x["readings"][0] for x in train}.isdisjoint({x["readings"][0] for x in test}))
        self.assertEqual({x["word"] for x in partition(words[::-1])[1]}, {x["word"] for x in test})

    def test_particle_window_never_reads_future_or_target(self):
        from phonetic_particle import windows
        import torch
        row = windows(torch.tensor([1, 2, 3, 4, 5, 6, 1, 9]), torch.tensor([3]))
        self.assertEqual(row.tolist(), [[0, 0, 0, 2, 3, 5, 6, 0]])

    def test_hold_can_protect_the_immediately_previous_character(self):
        from phonetic_eval import combine, build_decoder
        from phonetic import ROOT
        build_decoder()
        row = ("", "ㄊㄚ-ㄇㄣ˙", [[{"她": 0., "他": -12.}], [{"她": -8., "他": 0.}, {"們": 0.}]])
        free, protected = combine(ROOT/"build/model.bin", [row], [(2, 0, 0), (2, 0, 0, 0, 0, 0, 2, 50)])
        self.assertEqual(free[0]["seq"], ["她", "他們"])
        self.assertEqual(protected[0]["seq"], ["她", "她們"])

    def test_parallel_calibration_preserves_feature_mode(self):
        from phonetic_eval import combine
        from unittest.mock import patch
        from subprocess import CompletedProcess
        row = ("", "ㄊㄚ", [[{"他": 0.}]])
        def run(cmd, env, **kwargs):
            self.assertEqual(env.get("PHONETIC_FEATURES"), "1")
            return CompletedProcess(cmd, 0, stdout="他 1 2 3 4 5 6\n")
        with patch("phonetic_eval.subprocess.run", run):
            rows, = combine("model", [row, row], [(1,)], jobs=2, features=True)
        self.assertEqual(rows, [[["他", *"123456"]]]*2)

    def test_ranking_loss_rewards_the_original_and_ignores_padding(self):
        from train_contrast import ranking_loss
        import torch
        # 第一列是原句，第二列是同音競爭句。最後一格是補齊。
        y = torch.tensor([[3, 4, 0], [3, 5, 0]])
        logits = torch.zeros((2, 3, 8))
        base = ranking_loss(logits, y)
        logits[:, 1, 4] = 3.
        better = ranking_loss(logits, y)
        self.assertLess(better, base)
        logits[1, 2, 0] = 30.
        torch.testing.assert_close(ranking_loss(logits, y), better)

    def test_ranking_pairs_skip_equivalent_characters(self):
        from phonetic_contrast import select_negative
        self.assertEqual(select_negative("她在家", ["她在家", "他在家", "他再家"]), "他再家")
        self.assertIsNone(select_negative("她在家", ["他在家"]))

    def test_quantized_context_model_can_change_a_tie(self):
        from phonetic_lm import LanguageModel, export
        from phonetic_eval import combine, build_decoder
        from phonetic import ROOT
        import tempfile
        import torch
        build_decoder()
        with tempfile.TemporaryDirectory() as tmp:
            model = LanguageModel(64, 1, 8, 8)
            with torch.no_grad():
                for p in model.parameters():
                    p.zero_()
                model.norm.weight.fill_(1)
                model.emb.weight[2, 0] = 1.
                model.emb.weight[4, 0] = 2.
            torch.save(dict(config=model.config, state=model.state_dict(), chars="他她它牠", step=0), Path(tmp)/"tiny.pt")
            lm = Path(tmp)/"tiny.bin"
            export(Path(tmp)/"tiny.pt", lm)
            sample = [("", "ㄊㄚ", [[{"他": 0., "她": 0.}]])]
            rows, = combine(ROOT/"build/model.bin", sample, [(0, 0, 1, 0, 0, 2)], context=lm)
            self.assertEqual(rows[0]["seq"], ["她"])
            self.assertEqual(rows[0]["whole"], "她")

    def test_article_does_not_pass_future_text_as_context(self):
        from phonetic import article_cases
        rows = list(article_cases(["你看，這裡。\tㄋㄧˇ ㄎㄢˋ ， ㄓㄜˋ ㄌㄧˇ 。"]))
        self.assertEqual([row.before for row in rows], ["", "你看，"])
        self.assertEqual([row.text for row in rows], ["你看", "這裡"])
        self.assertEqual(rows[1].sounds, ["ㄓㄜˋ", "ㄌㄧˇ"])

    def test_next_character_cannot_see_the_answer(self):
        import torch
        from phonetic_lm import LanguageModel
        model = LanguageModel(64, 2, 32, 8).eval()
        with torch.no_grad():
            text = torch.tensor([[2, 4, 6, 8], [2, 4, 7, 9]])
            score = model(text)
            torch.testing.assert_close(score[0, :2], score[1, :2])
            self.assertFalse(torch.equal(score[0, 2], score[1, 2]))

    def test_neural_evidence_can_change_the_first_pass(self):
        from phonetic_eval import combine, build_decoder
        build_decoder()
        from phonetic import ROOT
        # 單字沒有前文，強烈證據應可分別選出「他」和「她」。
        sample = [("", "ㄊㄚ", [[{"他": 0., "她": -12.}]]),
                  ("", "ㄊㄚ", [[{"他": -12., "她": 0.}]])]
        out = combine(ROOT/"build/model.bin", sample, [(2., 0., 1.5)])
        self.assertEqual([x["seq"] for x in out[0]], [["他"], ["她"]])

    def test_prediction_is_constrained_to_the_input_syllable(self):
        from phonetic_net import Predictor
        import torch
        vocab = dict(chars=["", "|", "工", "公", "式"], sounds=["", "|", "ㄍㄨㄥ", "ㄕˋ"],
                     candidates=[[0], [1], [2, 3], [4]])
        model = Predictor(vocab).eval()
        with torch.no_grad():
            result = model.choose("前文", ["ㄍㄨㄥ", "ㄕˋ"])
        self.assertIn(result, ("公式", "工式"))

    def test_report_counts_wrong_characters_until_they_are_corrected(self):
        from phonetic_eval import report
        data = list(cases(["他在家\tㄊㄚ ㄗㄞˋ ㄐㄧㄚ"]))
        rows = [dict(whole="他在家", seq=["她", "她再", "他在家"])]
        normal = report(data, rows)
        self.assertEqual((normal["err"], normal["bad"]), (0, 0))
        self.assertEqual((normal["prefix_errors"], normal["prefix_chars"]), (1, 6))
        self.assertEqual(report(data, rows, strict=True)["prefix_errors"], 3)

    def test_every_prefix_counts_and_only_correct_to_wrong_is_damage(self):
        from phonetic import metrics
        result = metrics("我在家", ["我", "我在", "我再家"])
        self.assertEqual(result, (1, 1, 1))
        self.assertEqual(metrics("我在家", ["我", "我再", "我在家"]), (0, 1, 0))
        with self.assertRaises(ValueError):
            metrics("我在家", ["我", "我在家"])

    def test_exclude_held_out_text_even_in_a_longer_paragraph(self):
        from phonetic import exclude
        blocked = exclude(["我想回家", "明天早上我們一起吃早餐"])
        self.assertTrue(blocked("今天我想回家休息"))
        self.assertTrue(blocked("明天早上我們一起吃晚餐"))
        self.assertFalse(blocked("我們明天去吃飯"))

    def test_independent_phrases_exclude_nested_and_equivalent_training_text(self):
        import numpy as np
        from phonetic_transfer import independent
        from phonetic import Case

        items = [Case(s, [], "") for s in ("去臺北上課", "明天來上課", "去上課")]
        chars = ["", "", *"今天去台北上課"]
        # 第一筆跨過讀取區塊的邊界。最後一筆不能跨過片段分隔符。
        train = np.array([2, 3, 4, 5, 6, 7, 8, 4, 0, 7, 8])
        self.assertEqual(independent(items, chars, [train], chunk=4), items[1:])

    def test_replay_accumulates_changes_only_in_their_own_decision(self):
        import torch
        from train_zhang import score_change

        # 第一筆決策改了兩字，第二筆沒有可調整的位置。第三筆反向改字。
        rows = torch.tensor([0, 0, 2])
        keep = torch.tensor([0, 1, 2])
        edit = torch.tensor([1, 2, 1])
        hidden = torch.tensor([[1., 0.], [0., 2.], [0., 1.]])
        delta = torch.tensor([[0., 0.], [1., 1.], [1., 3.]], requires_grad=True)
        shift = score_change(3, rows, keep, edit, hidden, delta)
        torch.testing.assert_close(shift, .805*torch.tensor([5., 0., -2.]))
        shift.sum().backward()
        torch.testing.assert_close(delta.grad, .805*torch.tensor([[-1., 0.], [1., -1.], [0., 1.]]))

    def test_homophone_training_and_packing_round_half_steps_identically(self):
        import numpy as np
        import torch
        from train_homophone_head import quantized_rows

        # 第一列的第二個值是半格。縮放值若少一個最小刻度，取整結果會從 0 變成 1。
        rows = np.array([[.051691033, .00020350801, -.00020350801], [-1., .5, -.25], [0., 0., 0.]], dtype="f")
        scale = np.maximum(np.abs(rows).max(1, keepdims=True), 1e-8)/127
        expected = np.rint(rows/scale).clip(-127, 127).astype("i1")*scale
        self.assertEqual(expected[0, 1], 0.)
        for device in (["cpu", "cuda"] if torch.cuda.is_available() else ["cpu"]):
            with self.subTest(device=device):
                w = torch.tensor(rows, device=device, requires_grad=True)
                result = quantized_rows(w)
                np.testing.assert_array_equal(result.detach().cpu().numpy(), expected)
                result.sum().backward()
                torch.testing.assert_close(w.grad, torch.ones_like(w))

    def test_homophone_calibration_keeps_padding_and_quantizes_each_row(self):
        import numpy as np
        from train_zai import int8_row
        row = np.array([0., 1., -.25], dtype=np.float32)
        np.testing.assert_array_equal(int8_row(np.zeros_like(row)), np.zeros_like(row))
        np.testing.assert_allclose(int8_row(row), [0., 1., -32/127], atol=1e-7)

    def test_transfer_rounds_do_not_reuse_prior_phrases(self):
        from phonetic_transfer import select_rounds
        from phonetic import Case
        first, duplicate, second, spare = [Case(s, [], "") for s in ("臺北", "台北", "新竹", "高雄")]
        blocks = select_rounds([([first, spare], 1), ([duplicate, second, spare], 2)])
        self.assertEqual(blocks, [[first], [second, spare]])
        with self.assertRaises(ValueError):
            select_rounds([([first], 1), ([duplicate], 1)])

    def test_context_is_separate_from_the_answer(self):
        item, = cases(["公式\tㄍㄨㄥ-ㄕˋ\t數學要代入"])
        self.assertEqual((item.before, item.sounds, item.text), ("數學要代入", ["ㄍㄨㄥ", "ㄕˋ"], "公式"))
        with self.assertRaises(ValueError):
            list(cases(["公事\tㄍㄨㄥ"]))


if __name__ == "__main__":
    unittest.main()
