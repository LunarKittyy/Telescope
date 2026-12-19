use crate::motion_film::*;
use slint::{ModelRc, VecModel};
use slint_interpreter::{Struct, Value};
use std::rc::Rc;

pub(super) const DOC: &str = r#"
import { BannerArea, BannerData } from "shell/frame.slint";
import { Theme } from "@ui-kit/ui-kit.slint";
export component T inherits Window {
    width: 900px;
    height: 300px;
    background: Theme.ground;
    in property <[BannerData]> banners;
    out property <length> tail-y: tail.y;
    out property <int> closed-count;
    out property <string> closed-key;
    area := BannerArea {
        x: 0;
        y: 0;
        width: root.width;
        height: self.preferred-height;
        banners: root.banners;
        closed(key) => { root.closed-count += 1; root.closed-key = key; }
    }
    tail := Rectangle { y: area.preferred-height; x: 20px; width: 200px; height: 30px; background: #6a5acd; }
}
"#;

pub(super) fn row(key: &str, title: &str, text: &str, open: bool, rev: i32) -> Value {
    let actions: Vec<Value> = vec![Value::String("Try again".into())];
    Value::Struct(Struct::from_iter([
        ("key".to_string(), Value::String(key.into())),
        ("title".to_string(), Value::String(title.into())),
        ("text".to_string(), Value::String(text.into())),
        ("details".to_string(), Value::String("".into())),
        ("from".to_string(), Value::String("".into())),
        ("kind".to_string(), Value::String("err".into())),
        ("actions".to_string(), Value::Model(ModelRc::new(VecModel::from(actions)))),
        ("open".to_string(), Value::Bool(open)),
        ("rev".to_string(), Value::Number(f64::from(rev))),
    ]))
}

pub(super) const SHORT: &str = "Open Telescope on the phone and keep it on screen.";

pub(super) const LONG: &str = "Open Telescope on the phone and keep the app on screen. The phone needs to be on the same network as this computer, or plugged in with a USB cable, and it has to stay awake the whole time you stream. If the phone sleeps the picture stops until you wake it.";

pub(super) fn up() -> (slint_interpreter::ComponentInstance, Rc<VecModel<Value>>) {
    let ui = make(DOC, 900.0, 300.0);
    let model = Rc::new(VecModel::<Value>::default());
    set(&ui, "banners", Value::Model(ModelRc::from(model.clone())));
    step(FRAME);
    (ui, model)
}
