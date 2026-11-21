#!/usr/bin/env python3
"""训练「共振峰偏移」模型并导出 ONNX。

输入特征（8 维，顺序必须与 src/model.rs 一致）：
    0 prev_f1/1000   1 prev_f2/1000   2 (pitch_ratio - 1)
    3 consonant_id/32  4 vowel_id/8   5 duration_s
    6 velocity/100   7 常数 1（偏置）

标签（2 维）：F1/F2 偏移（Hz）。推理端会裁剪到 ±60Hz。

数据格式：CSV，逗号分隔，共 10 列（8 特征 + 2 标签），可带表头：
    prev_f1,prev_f2,pitch_ratio,consonant_id,vowel_id,duration_s,velocity,f1_offset,f2_offset

用法：
    python3 models/train_formant.py --csv my_data.csv -o models/formant_offset.onnx
    python3 models/train_formant.py --synthetic -o /tmp/demo.onnx   # 无数据时跑通链路

依赖：numpy、onnx（`pip install numpy onnx`）。用岭回归，闭式解，不需要 GPU。
"""
import argparse
import sys

import numpy as np
import onnx
from onnx import TensorProto, helper, numpy_helper

FEATURES = 8
OUTPUTS = 2


def load_csv(path):
    data = np.genfromtxt(path, delimiter=",", skip_header=1 if _has_header(path) else 0)
    if data.ndim != 2 or data.shape[1] != FEATURES + OUTPUTS:
        raise SystemExit(f"CSV 需要 {FEATURES + OUTPUTS} 列，实际 {data.shape}")
    return data[:, :FEATURES].astype(np.float64), data[:, FEATURES:].astype(np.float64)


def _has_header(path):
    with open(path, "r", encoding="utf-8", errors="ignore") as f:
        first = f.readline()
    try:
        [float(x) for x in first.split(",")]
        return False
    except ValueError:
        return True


def synthetic(n=2000, seed=7):
    """合成一份"听起来合理"的数据：音高升 → 共振峰上移，元音类别微调。"""
    rng = np.random.default_rng(seed)
    pitch = rng.uniform(-0.4, 0.6, size=(n, 1))
    vowel = rng.integers(0, 8, size=(n, 1)).astype(float) / 8.0
    rest = rng.normal(0, 0.3, size=(n, FEATURES - 2))
    X = np.zeros((n, FEATURES))
    X[:, 2:3] = pitch
    X[:, 4:5] = vowel
    X[:, 0:2] = rest[:, :2]
    X[:, 3:4] = rest[:, 2:3]
    X[:, 5:6] = rng.uniform(0.1, 1.5, size=(n, 1))
    X[:, 6:7] = rng.uniform(0.3, 1.0, size=(n, 1))
    X[:, 7] = 1.0

    f1 = 18.0 * pitch - 6.0 * (vowel - 0.5) + rng.normal(0, 0.6, size=(n, 1))
    f2 = 32.0 * pitch + 10.0 * (vowel - 0.5) + rng.normal(0, 0.6, size=(n, 1))
    Y = np.hstack([f1, f2])
    return X, Y


def fit_ridge(X, Y, lam=1e-3):
    # 目标列以外全部保留；偏置由第 8 列（恒 1）承担
    A = X.T @ X + lam * np.eye(X.shape[1])
    W = np.linalg.solve(A, X.T @ Y)
    return W  # (8, 2)


def export_onnx(W, path):
    W = W.astype(np.float32)
    b = np.zeros((OUTPUTS,), dtype=np.float32)
    nodes = [
        helper.make_node("MatMul", ["features", "W"], ["mm"], name="matmul"),
        helper.make_node("Add", ["mm", "b"], ["offsets"], name="add"),
    ]
    graph = helper.make_graph(
        nodes,
        "formant_offset",
        [helper.make_tensor_value_info("features", TensorProto.FLOAT, [1, FEATURES])],
        [helper.make_tensor_value_info("offsets", TensorProto.FLOAT, [1, OUTPUTS])],
        [numpy_helper.from_array(W, "W"), numpy_helper.from_array(b, "b")],
    )
    model = helper.make_model(graph, opset_imports=[helper.make_opsetid("", 17)], producer_name="nanofish")
    model.ir_version = 8
    onnx.checker.check_model(model)
    onnx.save(model, path)
    return path


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--csv", help="训练数据 CSV")
    ap.add_argument("--synthetic", action="store_true", help="用合成数据跑通链路")
    ap.add_argument("-o", "--out", default="models/formant_offset.onnx")
    ap.add_argument("--lambda", dest="lam", type=float, default=1e-3, help="岭回归正则")
    args = ap.parse_args()

    if args.csv:
        X, Y = load_csv(args.csv)
        print(f"数据: {X.shape[0]} 条，特征 {X.shape[1]}，标签 {Y.shape[1]}")
    elif args.synthetic:
        X, Y = synthetic()
        print(f"合成数据: {X.shape[0]} 条")
    else:
        ap.error("需要 --csv 或 --synthetic")

    W = fit_ridge(X, Y, args.lam)
    pred = X @ W
    mae = np.abs(pred - Y).mean(axis=0)
    print(f"训练 MAE: F1={mae[0]:.3f}Hz  F2={mae[1]:.3f}Hz")
    print("学到的权重（行=特征，列=F1/F2）：")
    print(np.array2string(W.T, precision=3, suppress_small=True))

    path = export_onnx(W, args.out)
    print(f"已导出 {path}（{__import__('os').path.getsize(path)} 字节）")
    print("替换 NanoFish/models/formant_offset.onnx 后重新编译，Rust 端 include_bytes! 会自动带上新模型。")


if __name__ == "__main__":
    sys.exit(main())
