import Witchy.SourceProofReplay
import Witchy.AuditRules
namespace Witchy.SourceReplayExamples
theorem cannot_reuse (self : Nat) : self < self := by
  first | witchy_replay_source_obligation | rfl
end Witchy.SourceReplayExamples
#audit_witchy
