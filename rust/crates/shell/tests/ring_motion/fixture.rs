use slint_interpreter::Value;

pub(super) const LENSES: &str = r#"
import { LensRow, LensTile, Theme } from "@ui-kit/ui-kit.slint";
export component T inherits Window {
    width: 400px;
    height: 80px;
    background: Theme.card;
    in property <[LensTile]> lenses;
    in property <int> picked: -1;
    out property <[length]> xs: r.tile-x;
    out property <[length]> ws: r.tile-w;
    out property <length> left: r.worm-left;
    out property <length> right: r.worm-right;
    r := LensRow { x: 10px; y: 10px; width: 380px; label: "Lens"; lenses: root.lenses; current: root.picked; }
}
"#;

pub(super) fn tiles(n: usize) -> Value {
    let all = [("0.5", "Ultra"), ("0.6", "Wide"), ("1", "Main"), ("2", "Zoom"), ("5", "Tele")];
    Value::Model(slint::ModelRc::new(slint::VecModel::from(all[..n].iter().enumerate().map(|(i, (n, name))| Value::Struct(slint_interpreter::Struct::from_iter([
        ("id".to_string(), Value::String(i.to_string().into())), ("number".to_string(), Value::String((*n).into())),
        ("unit".to_string(), Value::String("x".into())), ("rest".to_string(), Value::String((*name).into())), ("name".to_string(), Value::String((*name).into())),
    ]))).collect::<Vec<_>>())))
}
