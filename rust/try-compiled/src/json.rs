//! Property values from the dumped JSON: colours are {"$brush": "#rrggbbaa"} and pictures are left empty.

use serde_json::Value;
use slint::{Brush, Color, Image, ModelRc, SharedString, VecModel};

pub trait FromJson {
    fn from_json(v: &Value) -> Self;
}

pub fn colour(v: &Value) -> Color {
    let hex = v["$brush"].as_str().unwrap_or("#00000000");
    let n = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or(0);
    Color::from_argb_u8(n(7), n(1), n(3), n(5))
}

impl FromJson for f32 {
    fn from_json(v: &Value) -> f32 {
        v.as_f64().unwrap_or(0.0) as f32
    }
}
impl FromJson for i32 {
    fn from_json(v: &Value) -> i32 {
        v.as_f64().unwrap_or(0.0) as i32
    }
}
impl FromJson for i64 {
    fn from_json(v: &Value) -> i64 {
        v.as_f64().unwrap_or(0.0) as i64
    }
}
impl FromJson for bool {
    fn from_json(v: &Value) -> bool {
        v.as_bool().unwrap_or(false)
    }
}
impl FromJson for SharedString {
    fn from_json(v: &Value) -> SharedString {
        v.as_str().unwrap_or("").into()
    }
}
impl FromJson for Color {
    fn from_json(v: &Value) -> Color {
        colour(v)
    }
}
impl FromJson for Brush {
    fn from_json(v: &Value) -> Brush {
        colour(v).into()
    }
}
impl FromJson for Image {
    fn from_json(_: &Value) -> Image {
        Image::default()
    }
}
impl<T: FromJson + Clone + 'static> FromJson for ModelRc<T> {
    fn from_json(v: &Value) -> ModelRc<T> {
        ModelRc::new(VecModel::from(v.as_array().into_iter().flatten().map(T::from_json).collect::<Vec<T>>()))
    }
}
