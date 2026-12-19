mod motion_film;
#[path = "kit_r2_film/pan.rs"]
mod pan;

#[test]
fn a_pan_map_stays_inside_the_pad_and_moves_smoothly_while_zooming() {
    pan::the_pan_map_zooming_out_fast();
    pan::the_pan_map_zooming_back_and_forth();
}
