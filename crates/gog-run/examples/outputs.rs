//! Lists the monitors as gogtty sees them.

fn main() {
    for o in gog_run::display::outputs() {
        println!("{o:?}");
    }
}
