import Associated

def main : IO Unit := do
  for seed in [:32] do
    IO.println s!"constant-v1 {seed} {Associated.trial seed}"
  for seed in [:128] do
    IO.println s!"dimension-v1 {seed} {Associated.dimensionTrial seed}"
  for seed in [:1024] do
    IO.println (Associated.clauseTrial seed)
