//! Field sources and field arithmetic.
use super::{Add, BIG, def};
use crate::data::{Data, Field, MathOp};
use crate::noise::{Distance, Fractal, Noise, NoiseKind, NoiseParams};
use crate::registry::{NodeContext, NodeError, Outputs, ParamSpec, PortSpec, PortType};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(super) fn register(add: &mut Add<'_>) {
    add(
        def(
            "noise_field",
            "Noise field",
            "Seeded noise remapped to [min, max], sampled at absolute world coordinates.",
            vec![],
            vec![PortSpec::required("field", PortType::Field)],
            vec![
                ParamSpec::choice(
                    "noise",
                    &[
                        "perlin",
                        "simplex",
                        "worley_f1",
                        "worley_f2",
                        "worley_f2_minus_f1",
                    ],
                    "perlin",
                ),
                ParamSpec::choice("fractal", &["none", "fbm", "ridged"], "none"),
                ParamSpec::float("frequency", 0.05, 1.0e-6, BIG),
                ParamSpec::int("octaves", 4, 1, 16),
                ParamSpec::float("lacunarity", 2.0, 1.0, 16.0),
                ParamSpec::float("gain", 0.5, 0.0, 1.0),
                ParamSpec::choice("distance", &["euclidean", "manhattan"], "euclidean"),
                ParamSpec::float("jitter", 1.0, 0.0, 1.0),
                ParamSpec::float("min", 0.0, -BIG, BIG),
                ParamSpec::float("max", 1.0, -BIG, BIG),
            ],
        ),
        noise_field,
    );
    add(
        def(
            "surface_field",
            "Surface field",
            "Field from the ground: height (remapped over low..high), slope (degrees/90) or paint layer weight.",
            vec![],
            vec![PortSpec::required("field", PortType::Field)],
            vec![
                ParamSpec::choice("source", &["height", "slope", "layer"], "height"),
                ParamSpec::string("layer", ""),
                ParamSpec::float("low", 0.0, -BIG, BIG),
                ParamSpec::float("high", 100.0, -BIG, BIG),
            ],
        ),
        surface_field,
    );
    add(
        def(
            "field_math",
            "Field math",
            "Combines field `a` with field `b` (or the constant when `b` is not connected).",
            vec![
                PortSpec::required("a", PortType::Field),
                PortSpec::optional("b", PortType::Field),
            ],
            vec![PortSpec::required("field", PortType::Field)],
            vec![
                ParamSpec::choice(
                    "op",
                    &["add", "subtract", "multiply", "min", "max"],
                    "multiply",
                ),
                ParamSpec::float("constant", 1.0, -BIG, BIG),
            ],
        ),
        field_math,
    );
}

fn field_out(field: Field) -> Outputs {
    BTreeMap::from([("field".to_owned(), Data::field(field))])
}

fn noise_field(ctx: &NodeContext<'_>) -> Result<Outputs, NodeError> {
    let p = &ctx.params;
    let kind = match p.string("noise") {
        "simplex" => NoiseKind::Simplex,
        "worley_f1" => NoiseKind::WorleyF1,
        "worley_f2" => NoiseKind::WorleyF2,
        "worley_f2_minus_f1" => NoiseKind::WorleyF2MinusF1,
        _ => NoiseKind::Perlin,
    };
    let fractal = match p.string("fractal") {
        "fbm" => Fractal::Fbm,
        "ridged" => Fractal::Ridged,
        _ => Fractal::None,
    };
    let params = NoiseParams {
        kind,
        fractal,
        seed: ctx.seed,
        frequency: p.float("frequency"),
        octaves: p.int("octaves") as u32,
        lacunarity: p.float("lacunarity"),
        gain: p.float("gain"),
        distance: if p.string("distance") == "manhattan" {
            Distance::Manhattan
        } else {
            Distance::Euclidean
        },
        jitter: p.float("jitter"),
    };
    Ok(field_out(Field::Noise {
        noise: Box::new(Noise::new(params)),
        min: p.float("min") as f32,
        max: p.float("max") as f32,
    }))
}

fn surface_field(ctx: &NodeContext<'_>) -> Result<Outputs, NodeError> {
    let p = &ctx.params;
    Ok(field_out(match p.string("source") {
        "slope" => Field::Slope,
        "layer" => {
            if p.string("layer").is_empty() {
                return Err(NodeError::failed("source `layer` needs a layer name"));
            }
            Field::Layer(p.string("layer").to_owned())
        }
        _ => Field::Height {
            low: p.float("low") as f32,
            high: p.float("high") as f32,
        },
    }))
}

fn field_math(ctx: &NodeContext<'_>) -> Result<Outputs, NodeError> {
    let op = MathOp::parse(ctx.params.string("op")).unwrap_or(MathOp::Multiply);
    let a = ctx.field("a")?.clone();
    let b = ctx
        .optional_field("b")
        .cloned()
        .unwrap_or_else(|| Arc::new(Field::Constant(ctx.params.float("constant") as f32)));
    Ok(field_out(Field::Math { op, a, b }))
}
