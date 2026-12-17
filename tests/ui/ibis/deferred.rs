// Errors of `ibis_part!` with a file given with `deferred` or `external`.

// Looked up in the directory the program runs in.
cuprite_wire::ibis_part! {
    struct Relative {
        library: deferred("models/ibis_part.ibs"),
        component: "Chip",
    }
}

// Without the file too.
cuprite_wire::ibis_part! {
    struct NoComponent {
        library: deferred("${TEST_UNSET_MODELS}/ibis_part.ibs"),
        pins: { tx => "3" },
    }
}

// The file is there, so it is checked.
cuprite_wire::ibis_part! {
    struct BySignal {
        library: deferred("${TEST_MODELS}/ibis_part.ibs"),
        component: "Chip",
        pins: { tx => "TX" },
    }
}

// The function returning where the file is.
cuprite_wire::ibis_part! {
    struct Reserved {
        library: deferred("${TEST_UNSET_MODELS}/ibis_part.ibs"),
        component: "Chip",
        pins: { library => "3" },
    }
}

cuprite_wire::ibis_part! {
    struct NotDeclared {
        library: external("chip"),
        component: "Chip",
    }
}

fn main() {}
