/// What a check of a netlist or a board found.
#[derive(Debug, Default, PartialEq)]
pub struct Problems {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}
