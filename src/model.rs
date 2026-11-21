//! Phase 3.2：轻量 ONNX 推理（纯 Rust `tract`，无 C++ 依赖，可交叉编译到 Android）。
//!
//! 模型 `models/formant_offset.onnx` 输入 8 维特征、输出 F1/F2 偏移（Hz）：
//! ```text
//! [prev_f1/1000, prev_f2/1000, pitch_ratio-1, consonant/32,
//!  vowel/8, duration_s, velocity/100, 1]
//! ```
//! 当前权重是**占位**（线性、只对音高与元音类别敏感），等真实数据训练后再替换，
//! 推理链路与包体大小（模型 251 字节）保持不变。

use tract_onnx::prelude::*;

/// 偏移量上限，防止模型异常时把共振峰拉飞。
pub const MAX_OFFSET_HZ: f32 = 60.0;

pub struct FormantModel {
    plan: TypedSimplePlan<TypedModel>,
}

impl FormantModel {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let model = tract_onnx::onnx()
            .model_for_read(&mut std::io::Cursor::new(bytes))
            .map_err(|e| format!("读取 ONNX 失败: {e}"))?
            .with_input_fact(0, f32::fact([1, 8]).into())
            .map_err(|e| format!("设置输入维度失败: {e}"))?
            .into_optimized()
            .map_err(|e| format!("优化失败: {e}"))?
            .into_runnable()
            .map_err(|e| format!("编译失败: {e}"))?;
        Ok(Self { plan: model })
    }

    /// 返回 `[f1_offset, f2_offset]`（Hz），已裁剪到 ±[`MAX_OFFSET_HZ`]。
    pub fn predict(&self, features: [f32; 8]) -> Result<[f32; 2], String> {
        let input = tract_ndarray::Array2::from_shape_vec((1, 8), features.to_vec())
            .map_err(|e| e.to_string())?
            .into_tensor()
            .into();
        let outputs = self.plan.run(tvec![input]).map_err(|e| e.to_string())?;
        let arr = outputs[0]
            .to_array_view::<f32>()
            .map_err(|e| e.to_string())?;
        let f1 = arr[[0, 0]].clamp(-MAX_OFFSET_HZ, MAX_OFFSET_HZ);
        let f2 = arr[[0, 1]].clamp(-MAX_OFFSET_HZ, MAX_OFFSET_HZ);
        Ok([f1, f2])
    }
}

/// 内嵌模型（251 字节），无需外部文件即可在 Android 上运行。
pub fn embedded() -> Result<&'static FormantModel, String> {
    static MODEL: std::sync::OnceLock<Option<FormantModel>> = std::sync::OnceLock::new();
    let slot = MODEL.get_or_init(|| {
        FormantModel::from_bytes(include_bytes!("../models/formant_offset.onnx")).ok()
    });
    slot.as_ref()
        .ok_or_else(|| "内置 ONNX 模型加载失败".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_embedded_model_and_predicts() {
        let model = FormantModel::from_bytes(include_bytes!("../models/formant_offset.onnx"))
            .expect("load model");
        let features = [0.12, 0.08, 0.5, 0.1, 0.25, 0.5, 1.0, 1.0];
        let a = model.predict(features).unwrap();
        let b = model.predict(features).unwrap();

        // 与具体权重无关的约束：确定性、有限、裁剪在 ±MAX_OFFSET_HZ
        assert_eq!(a, b, "推理结果不确定");
        assert!(a.iter().all(|v| v.is_finite()));
        assert!(a.iter().all(|v| v.abs() <= MAX_OFFSET_HZ), "{a:?}");
    }

    #[test]
    fn neutral_pitch_produces_small_offsets() {
        let model = FormantModel::from_bytes(include_bytes!("../models/formant_offset.onnx"))
            .expect("load model");
        // 占位模型对"无音高偏移、无元音类别"的输入输出接近 0；
        // 换用真实训练模型后，这个断言可能不再成立，可改为范围断言。
        let out = model.predict([0.0, 0.0, 0.0, 0.0, 0.0, 0.5, 1.0, 1.0]).unwrap();
        assert!(out[0].abs() < 5.0 && out[1].abs() < 5.0, "{out:?}");
    }
}
