//! Extract the three checked types at allocation before erasure.
use crate::compiler::{check, logical_body::{Stmt, Value, Ty}, operations::BoxOp, parse};

fn source(seed: usize) -> String {
    let width = |i: usize| ["", "U8", "U16", "U64"][(seed >> i) & 3];
    let number = if seed & 256 == 0 { 42 } else { 256 };
    let mut text = String::from("fn main(allocator: Allocator):\n");
    let payload = if width(0).is_empty() {
        number.to_string()
    } else {
        text.push_str(&format!("    let input: {} = {number}\n", width(0)));
        "input".into()
    };
    let call = format!("memory.try_box(&allocator, {payload})");
    let written = width(6);
    if !written.is_empty() {
        text.push_str(&format!("    let made: Result<Box<{written}>, {written}> = {call}\n    match made:\n"));
    } else if seed & 1024 == 0 {
        text.push_str(&format!("    let made = {call}\n    match made:\n"));
    } else {
        text.push_str(&format!("    match {call}:\n"));
    }
    let annotation = |i| if width(i).is_empty() { String::new() } else { format!(": {}", width(i)) };
    let ok = if seed & 1024 == 0 && !width(2).is_empty() {
        format!("        Ok(b):\n            let owned: Box<{}> = b\n            let number = memory.unbox(owned)\n", width(2))
    } else {
        format!("        Ok(b):\n            let number{} = memory.unbox(b)\n", annotation(2))
    };
    let err = format!("        Err(back):\n            let original{} = back\n", annotation(4));
    if seed & 512 == 0 { text + &ok + &err } else { text + &err + &ok }
}

#[test]
#[ignore = "offline comparison of the input, owner and returned element of try_box"]
fn box_grid() {
    for seed in 0..2048 {
        let source = source(seed);
        let parsed = parse(&source).unwrap();
        match check::program(&parsed) {
            Err(e) => {
                assert!(e.message.contains("integer literal exceeds scalar range")
                    || e.message.contains("unsigned numbers of different widths")
                    || e.message.contains("scalar expression type mismatch: this is a `Box<"),
                    "{seed}: {}\n{source}", e.message);
                println!("box-v1 {seed} reject");
            }
            Ok(p) => {
                let f = p.functions.iter().find(|f| f.name == "main").unwrap();
                let (result, id, item) = f.body.iter().find_map(|s| {
                    let value = match s {
                        Stmt::Set(_, e) | Stmt::Match { value: e, .. } => e,
                        _ => return None,
                    };
                    let Value::BoxOp(BoxOp::AllocateOwned, id, args) = &value.kind else { return None };
                    Some((value.ty, *id, args[1].ty))
                }).unwrap();
                let [owner, returned] = p.types.result_sum(result).unwrap().arms;
                assert_eq!(owner, Ty::OwnedBox(id));
                let show = |t| p.types.display_type(t, f.definition, &[]).unwrap();
                println!("box-v1 {seed} {} {} {}", show(item), show(owner), show(returned));
            }
        }
    }
}
