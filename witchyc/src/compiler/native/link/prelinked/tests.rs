use super::*;
use crate::compiler::{native, proof_digest};
use object::{BigEndian, macho};

fn program(value: usize) -> Vec<u8> {
    let text = "[launch]\nversion = 1\n";
    let digest = proof_digest::bytes(text.as_bytes()).unwrap();
    let manifest = native::Manifest {
        text,
        digest: &digest, test: None,
    };
    let source = format!(
        "fn sum(n: U64) -> U64:
    if n == 0:
        return 0
    return n + sum(n - 1)

fn main(out: Console<Write>):
    out.print_int(sum({value}))
    out.print_byte(65)
"
    );
    native::compile(&source, &[0], None, &|_, _| Ok(()), Some(manifest), None)
        .unwrap()
        .0
        .bytes
}

#[test]
fn link_preserves_launch_plan_function_boundaries_and_every_signed_page() {
    let bytes = program(6);
    let edited = program(7);
    let app = application::Application::parse(&bytes).unwrap();
    let other = application::Application::parse(&edited).unwrap();
    let object = File::parse(&*bytes).unwrap();
    let data = object.section_by_name("__const").unwrap().data().unwrap();
    let end = object
        .symbol_by_name("_witchy_secret_slots")
        .unwrap()
        .address()
        - object
            .symbol_by_name("_witchy_entry_grants")
            .unwrap()
            .address();
    assert!(end > 9);
    for rt in [
        compact().unwrap(),
        standard().unwrap(),
        directory().unwrap(),
    ] {
        let image = app.link(rt).unwrap();
        let file = File::parse(&*image).unwrap();
        let start = rt.constants.start;
        assert_eq!(&image[start..start + end as usize], &data[..end as usize]);
        let helper = file
            .symbols()
            .find(|s| s.name().unwrap().starts_with("_witchy_function_"))
            .unwrap();
        assert!(helper.is_local() && rt.code.contains(&((helper.address() - rt.base) as usize)));
        let mut commands = file.macho_load_commands().unwrap();
        let (mut found, mut signed) = (false, false);
        while let Some(cmd) = commands.next().unwrap() {
            match cmd.cmd() {
                macho::LC_FUNCTION_STARTS => {
                    let data: &macho::LinkeditDataCommand<LittleEndian> = cmd.data().unwrap();
                    found = data
                        .function_starts(LittleEndian, &*image, rt.base)
                        .unwrap()
                        .any(|pc| pc.unwrap() == helper.address());
                }
                macho::LC_CODE_SIGNATURE => {
                    let data: &macho::LinkeditDataCommand<LittleEndian> = cmd.data().unwrap();
                    let sig = data.code_signature(LittleEndian, &*image).unwrap();
                    let blob = sig.blobs().next().unwrap().unwrap();
                    let cd = blob.code_directory().unwrap().unwrap();
                    let end = data.dataoff.get(LittleEndian) as usize;
                    assert_eq!(cd.code_limit(), end as u64);
                    assert_eq!(
                        cd.header().n_code_slots.get(BigEndian) as usize,
                        end.div_ceil(4096)
                    );
                    for (index, page) in image[..end].chunks(4096).enumerate() {
                        assert_eq!(cd.code_hash(index as u32).unwrap(), sha256(page).unwrap());
                    }
                    signed = true;
                }
                _ => (),
            }
        }
        assert!(found && signed);
        let changed = other.link(rt).unwrap();
        assert_ne!(
            file.mach_uuid().unwrap(),
            File::parse(&*changed).unwrap().mach_uuid().unwrap()
        );
        assert_eq!(app.link(rt).unwrap(), image);
    }
}

#[test]
fn incompatible_inputs_and_exhausted_slots_decline() {
    let mut bytes = program(5);
    assert!(application::Application::parse(&bytes[..32]).is_none());
    let mut rt = Runtime::parse(compact().unwrap().image, slots::COMPACT).unwrap();
    let app = application::Application::parse(&bytes).unwrap();
    rt.exports.clear();
    assert!(app.link(&rt).is_none());
    let mut rt = Runtime::parse(compact().unwrap().image, slots::COMPACT).unwrap();
    rt.code.end = rt.code.start + 4;
    assert!(app.link(&rt).is_none());
    let mut rt = Runtime::parse(compact().unwrap().image, slots::COMPACT).unwrap();
    rt.constants.end = rt.constants.start + 8;
    assert!(app.link(&rt).is_none());
    let object = File::parse(&*bytes).unwrap();
    let text = object.section_by_name("__text").unwrap();
    let offset = text.macho_section().reloff.get(LittleEndian) as usize;
    assert!(!text.macho_relocations().unwrap().is_empty());
    let mut unsupported = bytes.clone();
    unsupported[offset + 7] |= 0xf0;
    assert!(application::Application::parse(&unsupported).is_none());
    let grants = b"_witchy_entry_grants";
    let at = bytes
        .windows(grants.len())
        .position(|s| s == grants)
        .unwrap();
    bytes[at] = b'?';
    assert!(application::Application::parse(&bytes).is_none());
}
