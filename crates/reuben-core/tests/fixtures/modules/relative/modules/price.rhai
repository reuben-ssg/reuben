import "./shop/tax" as tax;

fn total(x) { x + tax::of(x) }
