-- A word is eight base-256 digits, least significant first.
namespace Bytes

abbrev Byte := Fin 256

def pack : List Byte → Nat
  | [] => 0
  | b :: rest => b.val + 256 * pack rest

def read : Nat → Nat → Nat
  | w, 0 => w % 256
  | w, i+1 => read (w / 256) i

theorem digit (xs : List Byte) (i : Nat) (h : i < xs.length) :
    read (pack xs) i = xs[i].val := by
  induction xs generalizing i with
  | nil => simp at h
  | cons b rest ih =>
    cases i with
    | zero =>
      simp [read, pack, Nat.mod_eq_of_lt b.isLt]
    | succ i =>
      have bound := b.isLt
      have step : (b.val + 256 * pack rest) / 256 = pack rest := by omega
      simpa [read, pack, step] using ih i (by simpa using h)

theorem fits (xs : List Byte) : pack xs < 256 ^ xs.length := by
  induction xs with
  | nil => decide
  | cons b rest ih =>
    have bound := b.isLt
    simp only [pack, List.length_cons, Nat.pow_succ]
    omega

theorem repeat_word (b : Byte) :
    pack (List.replicate 8 b) = b.val * 0x0101010101010101 := by
  simp only [List.replicate_succ, List.replicate_zero, pack]
  omega

theorem address (words i : Nat) (h : i < 8 * words) :
    i / 8 < words ∧ i % 8 < 8 ∧ 8 * (i / 8) + i % 8 = i := by
  omega

end Bytes
