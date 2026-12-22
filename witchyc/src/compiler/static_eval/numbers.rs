use super::*;

fn maximum(ty: Ty) -> u64 {
    if let Ty::Unsigned(s) = ty {
        s.layout().maximum()
    } else {
        u64::MAX
    }
}

pub(super) fn binary(op: Binary, a: u64, b: u64, ty: Ty) -> Result<Data> {
    use Binary::*;
    let value = match op {
        Add => a.checked_add(b),
        Sub => a.checked_sub(b),
        Mul => a.checked_mul(b),
        Div | Rem if b == 0 => return Err(error("division by zero during constant evaluation")),
        Div => Some(a / b),
        Rem => Some(a % b),
        Eq => Some((a == b) as u64),
        Ne => Some((a != b) as u64),
        Lt => Some((a < b) as u64),
        Le => Some((a <= b) as u64),
        Gt => Some((a > b) as u64),
        Ge => Some((a >= b) as u64),
        And => Some(a & b),
        Or => Some(a | b),
    };
    value
        .filter(|n| *n <= maximum(ty))
        .map(Data::Number)
        .ok_or_else(|| {
            let ty = match ty {
                Ty::Unsigned(s) => s.layout().name,
                _ => "U64",
            };
            let operator = match op {
                Add => "+",
                Sub => "-",
                Mul => "*",
                _ => "operation",
            };
            error(format!(
                "{a} {operator} {b} overflows {ty} during constant evaluation"
            ))
        })
}

pub(super) fn bits(op: Bits, a: u64, b: u64, ty: Ty) -> Result<Data> {
    use Bits::*;
    let mask = maximum(ty);
    let n = match op {
        And => a & b,
        Or => a | b,
        Xor => a ^ b,
        Not => !a,
        Shl | Shr if b >= u64::from(mask.count_ones()) => {
            return Err(error(format!(
                "constant shift by {b} exceeds the {}-bit operand width",
                mask.count_ones()
            )));
        }
        Shl => a << b,
        Shr => a >> b,
        WrapAdd => a.wrapping_add(b),
        WrapSub => a.wrapping_sub(b),
        WrapMul => a.wrapping_mul(b),
        MulHigh => ((a as u128 * b as u128) >> 64) as u64,
        CountOnes => a.count_ones() as u64,
        TrailingZeros => a.trailing_zeros() as u64,
        Packed(_) => return Err(error("packed operation in static code")),
    };
    Ok(Data::Number(n & mask))
}

pub(super) fn signed(op: Signed, a: u64, b: u64) -> Result<Data> {
    use Signed::*;
    let (a, b) = (a as i64, b as i64);
    let n = match op {
        FromBits | Bits => Some(a),
        Add => a.checked_add(b),
        Sub => a.checked_sub(b),
        Mul => a.checked_mul(b),
        Div | Rem if b == 0 => return Err(error("division by zero during constant evaluation")),
        Div => a.checked_div(b),
        Rem => Some(a.wrapping_rem(b)),
        Eq => Some((a == b) as i64),
        Ne => Some((a != b) as i64),
        Lt => Some((a < b) as i64),
        Le => Some((a <= b) as i64),
        Gt => Some((a > b) as i64),
        Ge => Some((a >= b) as i64),
    };
    n.map(|n| Data::Number(n as u64))
        .ok_or_else(|| error("signed overflow during constant evaluation"))
}

/// A number is held as its bits. A NaN's payload is not something a program can see, so every
/// NaN is the canonical one, as `F64.bits` gives it.
pub(super) fn float(op: super::super::operations::Float, a: u64, b: u64) -> Result<Data> {
    use super::super::operations::Float::*;
    let (x, y) = (f64::from_bits(a), f64::from_bits(b));
    let number = |n: f64| if n.is_nan() { 0x7ff8_0000_0000_0000 } else { n.to_bits() };
    Ok(Data::Number(match op {
        Add => number(x + y),
        Sub => number(x - y),
        Mul => number(x * y),
        Div => number(x / y),
        Neg => number(-x),
        Eq => (x == y) as u64,
        Ne => (x != y) as u64,
        Lt => (x < y) as u64,
        Le => (x <= y) as u64,
        Gt => (x > y) as u64,
        Ge => (x >= y) as u64,
        FromBits | Bits => number(x),
        FromU64 => (a as f64).to_bits(),
        FromI64 => (a as i64 as f64).to_bits(),
        ToI64 => {
            // -2^63 is an I64 and 2^63 is not.
            let whole = x.trunc();
            if !(-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&whole) {
                return Err(error("a number outside I64 in constant evaluation"));
            }
            whole as i64 as u64
        }
        Sqrt => number(x.sqrt()),
        Abs => number(x.abs()),
        Floor => number(x.floor()),
    }))
}
