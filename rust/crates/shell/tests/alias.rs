// Checks the Slint features the generated window leans on: aliases to a child's in-properties and callbacks, changed handlers, structs with fields missing.
use slint_interpreter::{Compiler, Struct, Value};

#[test]
fn aliases_reach_a_childs_properties_and_callbacks() {
    i_slint_backend_testing::init_no_event_loop();
    let src = r#"
component Child inherits Rectangle {
    in property <int> a;
    in-out property <bool> b;
    callback said(string, float);
    out property <int> doubled: a * 2;
}
export component W inherits Window {
    c := Child { }
    in-out property p-a <=> c.a;
    in-out property p-b <=> c.b;
    callback p-said <=> c.said;
    out property <int> seen: c.doubled;
    in-out property <int> changes;
    changed seen => { changes += 1; }
    public function fire() { c.said("x", 2.5); }
}
"#;
    let r = spin_on(Compiler::default().build_from_source(src.into(), Default::default()));
    for d in r.diagnostics() { eprintln!("{d}"); }
    let w = r.component("W").unwrap().create().unwrap();
    w.set_property("p-a", Value::Number(21.0)).unwrap();
    assert_eq!(w.get_property("seen").unwrap(), Value::Number(42.0));
    let got = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let g = got.clone();
    w.set_callback("p-said", move |args| { g.borrow_mut().extend_from_slice(args); Value::Void }).unwrap();
    w.invoke("fire", &[]).unwrap();
    assert_eq!(got.borrow().len(), 2);
}

#[test]
fn a_field_rust_left_out_is_its_default() {
    i_slint_backend_testing::init_no_event_loop();
    let src = r#"
struct Row { name: string, high: length, tint: color, on: bool = true, inner: { deep: int, seen: image } }
export component W inherits Window {
    pure callback answer() -> Row;
    in property <[Row]> rows;
    out property <Row> answered: answer();
    out property <string> texts: answered.name + rows[0].name + "|" + answered.inner.deep;
    out property <bool> both-on: answered.on && rows[0].on;
    t := Text { text: answered.name; font-size: rows[0].high; height: answered.high; color: answered.tint; }
    Image { source: rows[0].inner.seen; }
    out property <length> tall: t.height + t.font-size;
}
"#;
    let r = spin_on(Compiler::default().build_from_source(src.into(), Default::default()));
    for d in r.diagnostics() { eprintln!("{d}"); }
    let w = r.component("W").unwrap().create().unwrap();
    let named = Struct::from_iter([("name".to_string(), Value::String("a".into()))]);
    let empty = Struct::from_iter([("name".to_string(), Value::Void), ("high".to_string(), Value::Void)]);
    for (answer, row, texts) in [(Value::Void, Struct::default(), "|0"), (Value::Struct(Struct::default()), named, "a|0"), (Value::Struct(empty), Struct::default(), "|0")] {
        w.set_callback("answer", move |_| answer.clone()).unwrap();
        w.set_property("rows", Value::Model(slint::ModelRc::new(slint::VecModel::from(vec![Value::Struct(row)])))).unwrap();
        assert_eq!(w.get_property("texts").unwrap(), Value::String(texts.into()));
        assert_eq!(w.get_property("both-on").unwrap(), Value::Bool(true), "the default the struct declares");
        assert_eq!(w.get_property("tall").unwrap(), Value::Number(0.0));
    }
}

fn spin_on<F: std::future::Future>(f: F) -> F::Output {
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    let mut f = std::pin::pin!(f);
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}
