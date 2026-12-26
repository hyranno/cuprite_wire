use cuprite_wire::subcircuit::Interface;

#[derive(Interface)]
enum NotAStruct {
    A,
}

#[derive(Interface)]
struct Tuple<T>(T, T);

#[derive(Interface)]
struct NoParameter {
    input: u32,
}

#[derive(Interface)]
struct TwoParameters<T, U> {
    input: T,
    output: U,
}

#[derive(Interface)]
struct Bounded<T: Clone> {
    input: T,
}

#[derive(Interface)]
struct OtherField<T> {
    input: T,
    count: u32,
}

#[derive(Interface)]
struct TupleField<T> {
    pair: (T, T),
}

#[derive(Interface)]
struct ArrayOfOthers<T> {
    input: T,
    counts: [u32; 2],
}

// A type with the parameter that is no interface.
#[derive(Interface)]
struct NotAnInterface<T> {
    inputs: Vec<T>,
}

#[derive(Interface)]
struct Pair<T> {
    p: T,
    n: T,
}

// Arrays of interfaces are fields, not interfaces.
fn names_of_array() -> Vec<String> {
    <[Pair<u32>; 2] as Interface<u32>>::names()
}

fn main() {}
