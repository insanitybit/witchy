//! Field-wise encoding of private compiler data. These records are internal
//! to a single build. There are no numeric layout casts or raw Rust objects.
use proc_macro::TokenStream;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, parse_macro_input};

#[proc_macro_derive(Image, attributes(image_location))]
pub fn image(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let name = input.ident;
    let mut enc = Vec::new();
    let mut dec = Vec::new();
    let mut variant = |path, fields: syn::Fields, tag: Option<u8>| {
        let members: Vec<_> = fields.members().collect();
        let slots: Vec<_> = (0..members.len())
            .map(|n| format_ident!("field{n}"))
            .collect();
        let writes = fields.iter().zip(&slots).map(|(field, slot)| {
            if field.attrs.iter().any(|a| a.path().is_ident("image_location")) {
                quote!(out.location(#slot);)
            } else {
                quote!(crate::image::Image::encode(#slot, out);)
            }
        });
        let write_tag = tag.map(|n| quote!(out.push(#n);));
        let read_tag = tag.map(|n| quote!(#n =>));
        enc.push(quote! {
            #path { #(#members: #slots),* } => {
                #write_tag
                #(#writes)*
            }
        });
        dec.push(quote! {
            #read_tag Some(#path { #(#members: crate::image::Image::decode(input)?),* })
        });
    };
    let read = match input.data {
        Data::Struct(s) => {
            variant(quote!(Self), s.fields, None);
            quote!(#(#dec)*)
        }
        Data::Enum(e) => {
            for (i, v) in e.variants.into_iter().enumerate() {
                let id = v.ident;
                variant(
                    quote!(Self::#id),
                    v.fields,
                    Some(i.try_into().expect("too many variants")),
                );
            }
            quote!(match u8::decode(input)? { #(#dec,)* _ => None })
        }
        Data::Union(_) => panic!("unions do not have a library encoding"),
    };
    quote! {
        impl crate::image::Image for #name {
            fn encode(&self, out: &mut crate::image::Writer) {
                match self { #(#enc)* }
            }
            fn decode(input: &mut crate::image::Reader<'_>) -> Option<Self> {
                #read
            }
        }
    }
    .into()
}

// The toolchain builder invokes the stage-one compiler, then only relinks
// the CLI with the result. A direct Cargo build needs no prior compiler.
#[proc_macro]
pub fn installed(_: TokenStream) -> TokenStream {
    if let Some(path) = std::env::var_os("WITCHY_EMBED_STDLIB") {
        use sha2::{Digest, Sha256};
        let data = std::fs::read(path).expect("read precompiled standard library");
        let (body, checksum) = data.split_at(data.len().saturating_sub(64));
        if format!("{:x}", Sha256::digest(body)).as_bytes() != checksum {
            // A damaged staging file is a cache miss. Track its path so the
            // second build after regeneration still picks up the repair.
            return quote!({
                const _: &[u8] = include_bytes!(env!("WITCHY_EMBED_STDLIB"));
                &[] as &'static [u8]
            })
            .into();
        }
        quote!(include_bytes!(env!("WITCHY_EMBED_STDLIB")) as &'static [u8]).into()
    } else {
        quote!({
            const _: Option<&str> = option_env!("WITCHY_EMBED_STDLIB");
            &[] as &'static [u8]
        })
        .into()
    }
}

// Include the code consuming the image as well as the encoder. Changing a
// semantic rule can invalidate a body even if its Rust layout is unchanged.
#[proc_macro]
pub fn compiler_stamp(_: TokenStream) -> TokenStream {
    use sha2::{Digest, Sha256};
    use std::{fs, path::Path};

    fn add(hash: &mut Sha256, root: &Path, path: &Path) {
        if path.is_dir() {
            let mut files: Vec<_> = fs::read_dir(path)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect();
            files.sort();
            for file in files {
                if !file.is_symlink()
                    && (file.is_dir()
                        || matches!(
                            file.extension().and_then(|s| s.to_str()),
                            Some("wy" | "rs" | "in" | "lean")
                        ))
                {
                    add(hash, root, &file);
                }
            }
        } else {
            let data = fs::read(path).unwrap();
            hash.update(
                path.strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .as_bytes(),
            );
            hash.update([0]);
            hash.update((data.len() as u64).to_le_bytes());
            hash.update(data);
        }
    }

    let mut hash = Sha256::new();
    let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    for path in [
        "Cargo.lock",
        "Cargo.toml",
        "build.rs",
        "src",
        "library",
        "proof/Witchy",
        "proof/Witchy.lean",
        "tools/library-image/Cargo.toml",
        "tools/library-image/src",
    ] {
        add(&mut hash, &root, &root.join(path));
    }
    let stamp = format!("{:x}", hash.finalize());
    quote!(#stamp).into()
}
