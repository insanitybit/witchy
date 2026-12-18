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
