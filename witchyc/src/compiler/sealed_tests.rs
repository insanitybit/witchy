//! `sealed type`: built, written and taken apart only in the file that declares it.
use crate::diagnostic::Diagnostic;
const LIBRARY:&str="sealed type Meter:\n    data: Box<U8>\n    reading: U64\n\nfn meter_new(data: Box<U8>) -> Meter:\n    return Meter(data, 0)\n\nfn meter_bump(meter: &mut Meter):\n    (*meter).reading = (*meter).reading + 1\n    return\n\nfn meter_open(meter: Meter) -> Box<U8>:\n    return meter.data\n\n";
/// The library is one file and `client` is another.
fn checked(client:&str)->Result<(),Diagnostic>{
    let library=crate::compiler::exported(LIBRARY);let source=format!("{library}import 0\n{client}");let syntax=crate::compiler::parse_modules(&source,&[0,library.len()])?;
    let logical=super::check::program(&syntax)?;super::instances::prepare(logical)?;Ok(())
}
fn refused(client:&str)->String{checked(client).expect_err(client).message.to_string()}
#[test]
fn another_file_reads_and_passes_a_sealed_value_but_goes_through_its_functions(){
    checked("fn read(meter: &Meter) -> U64:\n    return (*meter).reading\n\nfn round(data: Box<U8>) -> Box<U8>:\n    let mut meter = meter_new(data)\n    meter_bump(&mut meter)\n    return meter_open(meter)\n\nfn main():\n    return\n").unwrap();
}
#[test]
fn another_file_cannot_construct_write_or_open_a_sealed_value(){
    for client in ["fn forge(data: Box<U8>) -> Meter:\n    return Meter(data, 99)\n\nfn main():\n    return\n",
        "fn tamper(meter: &mut Meter):\n    (*meter).reading = 99\n    return\n\nfn main():\n    return\n",
        "fn tamper(meter: Meter) -> Meter:\n    let mut mine = meter\n    mine.reading = 99\n    return mine\n\nfn main():\n    return\n",
        "fn open(meter: Meter) -> Box<U8>:\n    return meter.data\n\nfn main():\n    return\n",
        "fn open(meter: Meter) -> Box<U8>:\n    let Meter(data, reading) = meter\n    return data\n\nfn main():\n    return\n"]{
        assert!(refused(client).contains("sealed type"),"{client}");}
}
#[test]
fn the_defining_file_and_unsealed_types_are_unrestricted(){
    let source=format!("{LIBRARY}fn main():\n    return\n");
    super::check::program(&crate::compiler::parse(&source).unwrap()).unwrap();
    let open=crate::compiler::exported(&LIBRARY.replace("sealed type","type"));let source=format!("{open}import 0\nfn forge(data: Box<U8>) -> Meter:\n    return Meter(data, 99)\n\nfn main():\n    return\n");
    super::check::program(&crate::compiler::parse_modules(&source,&[0,open.len()]).unwrap()).unwrap();
}

// A marker on the family changes how existing instances are passed by value.
// Its fields still have their original properties.
#[test]
fn copying_is_independent_of_sealing_and_propagates_to_holders() {
    let record = "type Ticket<T>:\n    value: T\n";
    let program = "
type Holder:
    ticket: Ticket<U64>

fn relay<T: Any>(item: T) -> T:
    return item

fn copy<T>(item: T) -> T:
    return item

fn main():
    let first: Ticket<U64> = Ticket(7)
    let holder = Holder(first)
    let current = relay(holder)
    let number = copy(current.ticket.value)
";
    for sealed in ["", "sealed "] {
        let marked = format!("{sealed}{record}impl !Copy for Ticket\n{program}");
        let plain = format!("{sealed}{record}{program}");
        checked(&marked).unwrap();
        for (use_again, message) in [
            ("let again = first.value", "moved value"),
            ("let again = holder.ticket.value", "moved value"),
            ("let again = copy(current)", "not copied"),
        ] {
            checked(&format!("{plain}    {use_again}\n")).unwrap();
            let why = refused(&format!("{marked}    {use_again}\n"));
            assert!(why.contains(message), "{why}");
        }
    }
}

#[test]
fn no_copy_is_local_to_the_declaring_file_and_all_instances() {
    let family = "type Claim<T>:\n    key: T\n    rank: U64\n";
    for (line, message) in [
        ("impl !Copy for Meter", "file declaring that record"),
        ("impl !Copy for Claim<U64>", "without arguments"),
        ("impl !Copy for Claim\nimpl !Copy for Claim", "said twice"),
    ] {
        let why = refused(&format!("{family}{line}\nfn main():\n    return\n"));
        assert!(why.contains(message), "{why}");
    }
    let spread = "fn main():\n    let base: Claim<U64> = Claim(7, 1)\n    let next = Claim(..base, rank: 2)\n";
    checked(&format!("{family}{spread}")).unwrap();
    let why = refused(&format!("{family}impl !Copy for Claim\n{spread}"));
    assert!(why.contains("is `!Copy`"), "{why}");
}

#[test]
fn changing_a_negative_marker_invalidates_a_checkpoint_even_at_the_same_offset() {
    let text = "type A:\n    value: U64\nimpl !Send for A\nfn main():\n    return\n";
    let local = crate::compiler::parse(text).unwrap();
    let moved = crate::compiler::parse(&text.replace("!Send", "!Copy")).unwrap();
    assert!(!local.same_checkpoint_metadata(&moved));
    assert!(!local.same_except_body_and_literals(&moved, 1));
}
