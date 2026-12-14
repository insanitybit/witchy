//! Brands (docs/design-brands.md): what the instances made for them are.
fn instances(source: &str, name: &str) -> usize {
    let syntax = crate::compiler::parse(source).expect("parses");
    let logical = super::check::program(&syntax).expect("checks");
    let plan = super::instances::prepare(logical).expect("specializes");
    plan.instances.iter().filter(|instance| {
        let instance_name = plan.instance_name(instance);
        instance_name == name || instance_name.starts_with(&format!("{name}<"))
    }).count()
}
/// Erased at any depth: a brand inside a tuple, given to a generic function from two openings,
/// makes one instance (review: the anonymous record kept its brand, and there were two).
#[test]
fn a_brand_inside_a_tuple_is_erased() {
    let source = "type Row<G>:\n    n: U64\n\nfn issue<G: Fresh>() -> Row<G>:\n    return Row(2)\n\nfn keep<T>(v: T) -> T:\n    return v\n\nfn main():\n    brand issue() as a:\n        let v = keep((a, true))\n    brand issue() as b:\n        let w = keep((b, true))\n";
    assert_eq!(instances(source, "keep"), 1);
    // The same through a declared generic record and an anonymous sum.
    let wrapped = "type Row<G>:\n    n: U64\n\ntype Box<T>:\n    item: T\n\nfn issue<G: Fresh>() -> Row<G>:\n    return Row(2)\n\nfn keep<T>(v: T) -> T:\n    return v\n\nfn main():\n    brand issue() as a:\n        let v = keep(Box((a, 1)))\n    brand issue() as b:\n        let w = keep(Box((b, 1)))\n";
    assert_eq!(instances(wrapped, "keep"), 1);
}

#[test]
fn opening_requires_the_brand_keyword_and_as_binder() {
    let source = "fn main():\n    brand issue() as row:\n        ()\n";
    assert!(crate::compiler::parse(source).is_ok());
    assert!(crate::compiler::parse(&source.replace("brand", "with")).is_err());
    assert!(crate::compiler::parse(&source.replace(" as row", "")).is_err());
}

#[test]
fn a_brand_in_an_opaque_return_shares_codegen_without_losing_its_trait() {
    let source = "trait Read:\n    fn read(self: &Self) -> U64\n\ntype Number:\n    value: U64\n\nimpl Read for Number:\n    fn read(self: &Number) -> U64:\n        return self.value\n\nfn issue<G: Fresh>() -> impl Read:\n    return Number(3)\n\nfn get<T: Read>(value: &T) -> U64:\n    return value.read()\n\nfn main():\n    brand issue() as a:\n        let _ = get(&a)\n    brand issue() as b:\n        let _ = get(&b)\n";
    assert_eq!(instances(source, "get"), 1);
}

/// Sealing alone cannot authorize any relation between two numbers.
/// An equality must come from an opening, or from that opening's witness.
#[test]
fn an_extent_requires_a_real_brand_and_one_source_of_size() {
    let declarations = "sealed type Domain<G>:
    n: U64
    invariant n == extent(G)

sealed type Row<G>:
    offset: U64
    invariant offset < extent(G)
";
    for (signature, body, message) in [
        ("fn forge<G: Brand>() -> Domain<G>", "return Domain(4)", "an input that witnesses"),
        ("fn issue<G: Fresh>() -> Row<G>", "return Row(0)", "bind a fresh extent once"),
        ("fn issue<G: Fresh>(n: U64) -> Domain<G>", "let k = n\n    return Domain(k)", "directly returning one sealed record"),
        ("fn forge(d: &Domain<U64>) -> Row<U64>", "return Row(0)", "bounded `Brand`"),
        ("fn forge<T>(d: &Domain<T>) -> Row<T>", "return Row(0)", "bounded `Brand`"),
        ("fn wrong<A: Brand, B: Brand>(d: &Domain<A>, r: Row<B>) -> Row<B>", "return Row(0)", "an input that witnesses"),
        ("fn change<G: Brand>(r: &mut Row<G>)", "(*r).offset = 42", "an input that witnesses"),
    ] {
        let source = format!("{declarations}\n{signature}:\n    ensures true\n    proof:\n        auto\n    {body}\n\nfn main():\n    return\n");
        let tree = crate::compiler::parse(&source).unwrap();
        let refused = super::check::program(&tree).err().expect(signature);
        assert!(refused.message.contains(message), "{signature}: {refused:?}");
    }
}
