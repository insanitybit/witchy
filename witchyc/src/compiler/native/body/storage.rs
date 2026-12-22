use super::{Body, I64, InstBuilder, Result, TRAP, Value, error};
use crate::compiler::logical_body::{Expr, StorageOp, Ty, Value as Logical};
use cranelift_codegen::ir::AbiParam;
use cranelift_module::{Linkage, Module};

#[derive(Clone, Copy)]
pub(super) enum Access {
    Init,
    Take,
    Shared,
    Exclusive,
}

/// Fixed signatures at the native compiler/runtime boundary. All carriers
/// use the Darwin integer calling convention, including native addresses.
#[derive(Clone, Copy)]
pub(super) enum Runtime {
    AllocateBytes,
    FreshPosition,
    AllocateArray,
    GrowArray,
    CheckedAllocateArray,
    CheckedGrowArray,
    CheckedArrayRange,
    CheckedRead,
    CheckedReleaseArray,
    CheckedCell,
    FillArray,
    ReleaseBytes,
    CopySlice,
    Net,
    ReadInput,
    ReadInputLocal,
    ReadInputBulk,
    ReadSmall,
    DirectoryPath,
    TestSeed,
    ClockNow,
    ClockMonotonic,
    ClockTimer,
    ClockTimerEnd,
    ClockSet,
    RandNext,
    #[cfg(witchy_native_aws_lc)]
    P384Start,
    #[cfg(witchy_native_aws_lc)]
    P384Public,
    #[cfg(witchy_native_aws_lc)]
    P384Finish,
    #[cfg(witchy_native_aws_lc)]
    P384Close,
    #[cfg(witchy_native_aws_lc)]
    P384Agree,
    ArgsCount,
    SeekFile,
    ArgsSelect,
    ArgsByte,
    EnvNameByte,
    GrantName,
    GrantLookup,
    EnvLookup,
    EnvValueByte,
    EnvNameAt,
    FileStatus,
    PublicDigest,
    #[cfg(witchy_native_aws_lc)]
    PublicVerify,
    #[cfg(witchy_native_aws_lc)]
    PublicRsaVerify,
    #[cfg(witchy_native_aws_lc)]
    PublicP256Verify,
    #[cfg(witchy_native_aws_lc)]
    PkixVerify,
    #[cfg(witchy_native_aws_lc)]
    TlsAead,
    #[cfg(witchy_native_aws_lc)]
    VerifyTag48,
    #[cfg(witchy_native_aws_lc)]
    SecretRead,
    #[cfg(witchy_native_aws_lc)]
    SecretSeal,
    #[cfg(witchy_native_aws_lc)]
    SecretHmacSha384,
    #[cfg(witchy_native_aws_lc)]
    SecretStore,
    #[cfg(witchy_native_aws_lc)]
    SignerSign,
    #[cfg(witchy_native_aws_lc)]
    Mldsa87SignerSign,
    #[cfg(witchy_native_aws_lc)]
    TlsSignerSign,
    #[cfg(witchy_native_aws_lc)]
    SignerPublic,
    #[cfg(witchy_native_aws_lc)]
    Mldsa87SignerPublic,
    FileByte,
    FileSnapshotRemaining,
    LocalExchange,
    FileRead,
    WriteFile,
    Directory,
    Exec,
    FileClose,
    TaskSpawn,
    TaskStep,
    TaskStatus,
    TaskWord,
    TaskActive,
    TaskPause,
    TaskFinish,
    ThreadSpawn,
    ThreadJoin,
    WorkerEnter,
    WorkerLeave,
    WorkerPool,
    WorkerSubmit,
    WorkerStat,
    WorkerClose,
    ChannelGate,
    TaskAttach,
    TaskTeam,
    TaskPin,
    TaskUnpin,
    TestOrder,
    WorkerCancelled,
    WorkerCancel,
    WorkerToken,
    WorkerReady,
    RuntimeEnter,
    RuntimeLeave,
}

impl Runtime {
    /// Whether the emitter takes the shared table lock for this call.
    /// Task switches, stream I/O, worker dispatch and joins use their own
    /// synchronization. Caller-owned memory and atomic counters need none.
    fn locked(self) -> bool {
        !matches!(
            self,
            Self::TaskSpawn | Self::TaskStep | Self::TaskStatus | Self::TaskWord
                | Self::TaskActive | Self::TaskPause | Self::TaskFinish | Self::TaskAttach | Self::TestOrder
                | Self::TaskTeam | Self::TaskPin | Self::TaskUnpin
                | Self::ThreadSpawn | Self::ThreadJoin
                | Self::ReadInput | Self::ReadInputLocal | Self::ReadInputBulk
                | Self::WorkerEnter | Self::WorkerLeave
                | Self::WorkerPool | Self::WorkerSubmit | Self::WorkerStat
                | Self::ChannelGate | Self::WorkerClose | Self::WorkerCancelled | Self::WorkerCancel
                | Self::WorkerToken | Self::WorkerReady
                | Self::RuntimeEnter | Self::RuntimeLeave | Self::AllocateArray | Self::GrowArray
                | Self::AllocateBytes | Self::ReleaseBytes | Self::FillArray
                | Self::FreshPosition | Self::CopySlice | Self::ClockNow | Self::ClockMonotonic
                | Self::Net | Self::ClockTimer | Self::ClockTimerEnd
        )
    }

    fn signature(self) -> (&'static str, usize, bool, bool) {
        let base = |name, count, returns| (name, count, returns, false);
        let platform_crypto = |name, count, returns| (name, count, returns, cfg!(witchy_native_aws_lc));
        #[cfg(witchy_native_aws_lc)]
        let aws_lc = |name, count, returns| (name, count, returns, true);
        match self {
            Self::TaskSpawn => base("witchy_task_spawn", 5, true),
            Self::TaskStep => base("witchy_task_step", 2, true),
            Self::TaskStatus => base("witchy_task_status", 1, true),
            Self::TaskWord => base("witchy_task_word", 0, true),
            Self::TaskActive => base("witchy_task_active", 0, true),
            Self::TaskPause => base("witchy_task_pause", 1, true),
            Self::TaskFinish => base("witchy_task_finish", 1, false),
            Self::ThreadSpawn => base("witchy_thread_spawn", 5, true),
            Self::ThreadJoin => base("witchy_thread_join", 3, false),
            Self::WorkerPool => base("witchy_worker_pool", 4, true),
            Self::WorkerSubmit => base("witchy_worker_submit", 6, true),
            Self::WorkerStat => base("witchy_worker_stat", 2, true),
            Self::WorkerClose => base("witchy_worker_close", 1, false),
            Self::TestOrder => base("witchy_test_order", 1, true),
            Self::TaskTeam => base("witchy_task_team", 1, true),
            Self::TaskPin => base("witchy_task_pin", 0, false),
            Self::TaskUnpin => base("witchy_task_unpin", 0, false),
            Self::TaskAttach => base("witchy_task_attach", 2, false),
            Self::ChannelGate => base("witchy_channel_gate", 3, true),
            Self::WorkerCancelled => base("witchy_worker_cancelled", 0, true),
            Self::WorkerCancel => base("witchy_worker_cancel", 1, false),
            Self::WorkerToken => base("witchy_worker_token", 1, true),
            Self::WorkerReady => base("witchy_worker_ready", 1, true),
            Self::WorkerEnter => base("witchy_worker_enter", 0, true),
            Self::WorkerLeave => base("witchy_worker_leave", 1, false),
            Self::RuntimeEnter => base("witchy_runtime_enter", 0, false),
            Self::RuntimeLeave => base("witchy_runtime_leave", 0, false),
            Self::CheckedAllocateArray => base("witchy_checked_allocate_array", 4, true),
            Self::CheckedGrowArray => base("witchy_checked_grow_array", 7, true),
            Self::GrowArray => base("witchy_grow_array", 7, true),
            Self::CheckedArrayRange => base("witchy_checked_array_range", 4, true),
            Self::CheckedRead => base("witchy_checked_read", 6, true),
            Self::CheckedReleaseArray => base("witchy_checked_release_array", 3, false),
            Self::CheckedCell => base("witchy_checked_cell", 3, true),
            Self::AllocateArray => base("witchy_allocate_array", 4, true),
            Self::FillArray => base("witchy_fill_array", 4, false),
            Self::FreshPosition => base("witchy_fresh_position", 1, true),
            Self::AllocateBytes => base("witchy_allocate_bytes", 3, true),
            Self::ReleaseBytes => base("witchy_release_bytes", 2, false),
            #[cfg(witchy_native_aws_lc)]
            Self::PublicVerify => aws_lc("witchy_public_mldsa_verify", 7, true),
            #[cfg(witchy_native_aws_lc)]
            Self::PublicRsaVerify => aws_lc("witchy_public_rsa_pkcs1_sha256_verify", 8, true),
            #[cfg(witchy_native_aws_lc)]
            Self::PublicP256Verify => aws_lc("witchy_public_p256_verify", 6, true),
            #[cfg(witchy_native_aws_lc)]
            Self::PkixVerify => aws_lc("witchy_pkix_verify", 10, true),
            #[cfg(witchy_native_aws_lc)]
            Self::TlsAead => aws_lc("witchy_tls13_aead", 11, true),
            #[cfg(witchy_native_aws_lc)]
            Self::VerifyTag48 => aws_lc("witchy_verify_tag48", 4, true),
            #[cfg(witchy_native_aws_lc)]
            Self::SecretRead => aws_lc("witchy_secret_read", 3, true),
            #[cfg(witchy_native_aws_lc)]
            Self::SecretSeal => aws_lc("witchy_secret_seal", 3, true),
            #[cfg(witchy_native_aws_lc)]
            Self::SecretHmacSha384 => aws_lc("witchy_secret_hmac_sha384", 5, true),
            #[cfg(witchy_native_aws_lc)]
            Self::SecretStore => aws_lc("witchy_secret_store", 3, true),
            #[cfg(witchy_native_aws_lc)]
            Self::SignerSign => aws_lc("witchy_signer_sign", 5, true),
            #[cfg(witchy_native_aws_lc)]
            Self::Mldsa87SignerSign => aws_lc("witchy_mldsa87_signer_sign", 5, true),
            #[cfg(witchy_native_aws_lc)]
            Self::TlsSignerSign => aws_lc("witchy_tls_signer_sign", 5, true),
            #[cfg(witchy_native_aws_lc)]
            Self::SignerPublic => aws_lc("witchy_signer_public", 3, true),
            #[cfg(witchy_native_aws_lc)]
            Self::Mldsa87SignerPublic => aws_lc("witchy_mldsa87_signer_public", 3, true),
            Self::PublicDigest => platform_crypto("witchy_public_digest", 5, true),
            Self::FileStatus => base("witchy_file_status", 1, true),
            Self::FileByte => base("witchy_file_byte", 1, true),
            Self::FileSnapshotRemaining => base("witchy_file_snapshot_remaining", 1, true),
            Self::LocalExchange => base("witchy_local_service_exchange", 5, true),
            Self::Directory => base("witchy_directory", 3, true),
            Self::Exec => base("witchy_exec", 3, true),
            Self::WriteFile => base("witchy_write_file", 4, true),
            Self::FileRead => base("witchy_file_read", 3, true),
            Self::FileClose => base("witchy_file_close", 1, true),
            Self::GrantName => base("witchy_grant_name", 2, false),
            Self::GrantLookup => base("witchy_grant_lookup", 1, true),
            Self::EnvNameByte => base("witchy_env_name_byte", 2, false),
            Self::EnvLookup => base("witchy_env_lookup", 1, true),
            Self::EnvValueByte => base("witchy_env_value_byte", 2, true),
            Self::EnvNameAt => base("witchy_env_name_at", 2, true),
            Self::SeekFile => base("witchy_file_seek", 2, true),
            Self::ArgsCount => base("witchy_args_count", 1, true),
            Self::ArgsSelect => base("witchy_args_select", 2, true),
            Self::ArgsByte => base("witchy_args_byte", 2, true),
            Self::RandNext => platform_crypto("witchy_rand_next", 1, true),
            #[cfg(witchy_native_aws_lc)]
            Self::P384Start => aws_lc("witchy_p384_start", 1, true),
            #[cfg(witchy_native_aws_lc)]
            Self::P384Public => aws_lc("witchy_p384_public", 3, true),
            #[cfg(witchy_native_aws_lc)]
            Self::P384Finish => aws_lc("witchy_p384_finish", 5, true),
            #[cfg(witchy_native_aws_lc)]
            Self::P384Close => aws_lc("witchy_p384_close", 1, true),
            #[cfg(witchy_native_aws_lc)]
            Self::P384Agree => aws_lc("witchy_p384_agree", 7, true),
            Self::ClockNow => base("witchy_clock_now_ms", 1, true),
            Self::ClockMonotonic => base("witchy_clock_monotonic_ns", 1, true),
            Self::ClockTimer => base("witchy_clock_timer", 2, true),
            Self::ClockTimerEnd => base("witchy_clock_timer_end", 2, false),
            Self::ClockSet => base("witchy_clock_set", 2, false),
            Self::ReadInput => base("witchy_read", 2, true),
            Self::ReadInputLocal => base("witchy_read_local", 2, true),
            Self::ReadSmall => base("witchy_directory_read_small", 3, true),
            Self::DirectoryPath => base("witchy_directory_path", 3, false),
            Self::TestSeed => base("witchy_test_io_seed", 3, false),
            Self::ReadInputBulk => base("witchy_read_input_bulk", 3, true),
            Self::Net => base("witchy_native_net", 4, true),
            Self::CopySlice => base("witchy_copy_slice", 3, false),
        }
    }
}

pub(super) const ALLOCATION_REQUIRED: &str =
    "native storage operations require Allocation<T>; track occupancy in the owning collection";

impl Body<'_, '_> {
    pub(super) fn runtime(
        &mut self,
        function: Runtime,
        arguments: &[Value],
    ) -> Result<Option<Value>> {
        let (name, count, returns, requires_aws_lc) = function.signature();
        // Bind the adapter at emission. Ordinary images keep the direct calls,
        // including when they import testing without using a virtual provider.
        let name = if self.plan.test_streams && matches!(function, Runtime::Net) {
            "witchy_test_io_net"
        } else if self.plan.test_directories {
            match function {
                Runtime::Directory => "witchy_test_io_directory",
                Runtime::DirectoryPath => "witchy_test_io_directory_path",
                Runtime::ReadSmall => "witchy_test_io_directory_read_small",
                Runtime::FileStatus => "witchy_test_io_file_status",
                Runtime::FileByte => "witchy_test_io_file_byte",
                Runtime::FileSnapshotRemaining => "witchy_test_io_file_snapshot_remaining",
                Runtime::FileRead => "witchy_test_io_file_read",
                Runtime::FileClose => "witchy_test_io_file_close",
                Runtime::SeekFile => "witchy_test_io_file_seek",
                Runtime::WriteFile => "witchy_test_io_write_file",
                _ => name,
            }
        } else {
            name
        };
        self.requires_aws_lc |= requires_aws_lc;
        let mut signature = self.module.make_signature();
        signature.params.resize(count, AbiParam::new(I64));
        if returns {
            signature.returns.push(AbiParam::new(I64));
        }
        let id = self
            .module
            .declare_function(name, Linkage::Import, &signature)
            .map_err(error)?;
        let reference = self.module.declare_func_in_func(id, self.fb.func);
        self.reads.clear();
        let locked = function.locked();
        if locked {
            self.runtime(Runtime::RuntimeEnter, &[])?;
        }
        let call = self.fb.ins().call(reference, arguments);
        let result = self.fb.inst_results(call).first().copied();
        if locked {
            self.runtime(Runtime::RuntimeLeave, &[])?;
        }
        Ok(result)
    }

    /// Call a package's C function (`trusted extern fn`, docs/c-bindings.md): a slice passes as
    /// its address and length, a `&Dir` as its handle, a scalar as itself, each a 64-bit word.
    /// The result is narrowed to its type: C leaves the high bits of a narrow result unset.
    pub(super) fn foreign(&mut self, ty: Ty, symbol: &str, args: &[Expr]) -> Result<Vec<Value>> {
        use crate::compiler::logical_body::Pointee;
        use cranelift_codegen::ir::condcodes::IntCC;
        let mut words = Vec::new();
        for arg in args {
            match arg.ty {
                Ty::Borrow { pointee: Pointee::Slice(_), .. } => {
                    let (address, length) = self.slice(arg)?;
                    words.extend([address, length]);
                }
                Ty::Borrow { pointee: Pointee::Host(_), .. } => {
                    let handle = self.handle(arg)?;
                    words.push(handle);
                }
                _ => {
                    let word = self.one(arg)?;
                    words.push(word);
                }
            }
        }
        let mut signature = self.module.make_signature();
        signature.params.resize(words.len(), AbiParam::new(I64));
        if ty != Ty::Unit {
            signature.returns.push(AbiParam::new(I64));
        }
        let id = self
            .module
            .declare_function(symbol, Linkage::Import, &signature)
            .map_err(error)?;
        let reference = self.module.declare_func_in_func(id, self.fb.func);
        self.reads.clear();
        self.foreign = true;
        let call = self.fb.ins().call(reference, &words);
        let Some(&result) = self.fb.inst_results(call).first() else {
            return Ok(vec![]);
        };
        let mask = match ty {
            Ty::Unsigned(crate::compiler::scalar::Scalar::U8) => Some(0xff),
            Ty::Unsigned(crate::compiler::scalar::Scalar::U16) => Some(0xffff),
            Ty::Unsigned(crate::compiler::scalar::Scalar::U32 | crate::compiler::scalar::Scalar::Size32) => Some(0xffff_ffff),
            _ => None,
        };
        let value = if ty == Ty::Bool {
            let set = self.fb.ins().icmp_imm_u(IntCC::NotEqual, result, 0);
            self.fb.ins().uextend(I64, set)
        } else if let Some(mask) = mask {
            self.fb.ins().band_imm_u(result, mask)
        } else {
            result
        };
        Ok(vec![value])
    }

    pub(super) fn runtime_value(&mut self, function: Runtime, arguments: &[Value]) -> Result<Value> {
        self.runtime(function, arguments)?
            .ok_or_else(|| error("missing native runtime result"))
    }

    pub(super) fn constant(&mut self, value: u64) -> Value {
        self.fb.ins().iconst(I64, value as i64)
    }

    /// Store the low `count` bytes of `word`, at most eight, with no byte written outside them:
    /// one store of a whole word, else stores of both ends that may overlap in the middle.
    fn store_word_prefix(&mut self, address: Value, word: Value, count: Value) {
        use cranelift_codegen::ir::{MemFlagsData, types::{I8, I32}};
        let flags = MemFlagsData::new();
        // A written count needs no test, and the body is then small enough to inline.
        if self.literal(count) == Some(8) {
            self.fb.ins().store(flags, word, address, 0);
            return;
        }
        let [whole, part, half, few, some, done] = std::array::from_fn(|_| self.fb.create_block());
        let eight = self.fb.ins().icmp_imm_u(super::IntCC::Equal, count, 8);
        self.fb.ins().brif(eight, whole, &[], part, &[]);
        self.fb.seal_block(whole);
        self.fb.seal_block(part);

        self.fb.switch_to_block(whole);
        self.fb.ins().store(flags, word, address, 0);
        self.fb.ins().jump(done, &[]);

        self.fb.switch_to_block(part);
        let four = self.fb.ins().icmp_imm_u(super::IntCC::UnsignedGreaterThanOrEqual, count, 4);
        self.fb.ins().brif(four, half, &[], few, &[]);
        self.fb.seal_block(half);
        self.fb.seal_block(few);

        // Four to seven: the first four and the last four.
        self.fb.switch_to_block(half);
        self.store_word_bytes(address, word, count, I32);
        self.fb.ins().jump(done, &[]);

        // One to three: the first, the middle and the last.
        self.fb.switch_to_block(few);
        self.fb.ins().brif(count, some, &[], done, &[]);
        self.fb.seal_block(some);
        self.fb.switch_to_block(some);
        self.store_word_bytes(address, word, count, I8);
        let middle = self.fb.ins().ushr_imm_u(count, 1);
        let bits = self.fb.ins().ishl_imm_u(middle, 3);
        let value = self.fb.ins().ushr(word, bits);
        let at = self.fb.ins().iadd(address, middle);
        self.fb.ins().istore8(flags, value, at, 0);
        self.fb.ins().jump(done, &[]);
        self.fb.seal_block(done);
        self.fb.switch_to_block(done);
    }

    fn literal(&self, value: Value) -> Option<i64> {
        use cranelift_codegen::ir::{InstructionData, Opcode, ValueDef};
        let dfg = &self.fb.func.dfg;
        let ValueDef::Result(inst, _) = dfg.value_def(dfg.resolve_aliases(value)) else { return None };
        match dfg.insts[inst] {
            InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } => Some(imm.bits()),
            _ => None,
        }
    }

    /// The first and the last `ty` of the low `count` bytes of `word`.
    fn store_word_bytes(&mut self, address: Value, word: Value, count: Value, ty: cranelift_codegen::ir::Type) {
        let flags = cranelift_codegen::ir::MemFlagsData::new();
        let first = self.fb.ins().ireduce(ty, word);
        self.fb.ins().store(flags, first, address, 0);
        let from = self.fb.ins().iadd_imm_s(count, -i64::from(ty.bytes()));
        let bits = self.fb.ins().ishl_imm_u(from, 3);
        let shifted = self.fb.ins().ushr(word, bits);
        let last = self.fb.ins().ireduce(ty, shifted);
        let at = self.fb.ins().iadd(address, from);
        self.fb.ins().store(flags, last, at, 0);
    }

    pub(super) fn allocator_grant(&mut self, receiver: &Expr) -> Result<Value> {
        if self.abi.allocator_marker && super::super::demand::marker(receiver) {
            // Same marker as EntryAllocator. Launch and heap still verify the grant.
            return Ok(self.constant(2));
        }
        self.handle(receiver)
    }

    pub(super) fn handle(&mut self, receiver: &Expr) -> Result<Value> {
        let address = self.one(receiver)?;
        Ok(self.load_word(address))
    }

    pub(super) fn allocation(
        &mut self,
        ty: Ty,
        allocator: &Expr,
        capacity: &Expr,
        type_id: u32,
    ) -> Result<Vec<Value>> {
        if !self.is_direct(type_id - 1)? {
            return Err(error(ALLOCATION_REQUIRED));
        }
        let grant = self.allocator_grant(allocator)?;
        let count = self.one(capacity)?;
        let element = self.buffer_element(type_id - 1)?;
        let storage = self.layout.storage(element)?;
        let stride = self.constant(u64::from(storage.size));
        let align = self.constant(u64::from(storage.align));
        let allocate = if self.check_allocations { Runtime::CheckedAllocateArray } else { Runtime::AllocateArray };
        // The launcher enables the allocator before entry. A direct
        // zero-byte request with that exact marker returns the alignment,
        // never fails and affects none of the allocator diagnostics.
        // Preserve both operands and retain the runtime validation for
        // every unproven grant, checked build or observed allocation.
        let base = if self.loops.empty_allocations && !self.check_allocations
            && self.abi.allocator_marker && self.literal_word(grant) == Some(2)
            && storage.align.is_power_of_two() && storage.align <= 8
            && (storage.size == 0 || self.literal_word(count) == Some(0))
        {
            self.loops.empty_requests += 1;
            align
        } else {
            self.runtime_value(allocate, &[grant, count, stride, align])?
        };
        let failed = self.fb.ins().icmp_imm_s(super::IntCC::Equal, base, 0);
        self.result(ty, failed, |_| Ok(vec![base]), |b| Ok(vec![b.constant(1)]))
    }

    /// Whether `buffer` is a `Allocation`.
    pub(super) fn is_direct(&self, buffer: u32) -> Result<bool> {
        self.layout.types.element_layouts().get(buffer as usize).map(|b| b.direct).ok_or_else(|| error("missing native buffer type"))
    }

    pub(super) fn buffer_element(&self, buffer: u32) -> Result<Ty> {
        self.layout
            .types
            .element_layouts()
            .get(buffer as usize)
            .map(|b| b.element)
            .ok_or_else(|| error("missing native buffer element"))
    }

    // Only a shared read can use immutable backing storage. An exclusive
    // borrow or a replacement still requires a live heap allocation.
    pub(super) fn checked_access(&mut self, base: Value, index: Option<Value>, count: Value, stride: u32, access: Access) -> Result<Value> {
        let mode = match access {
            Access::Init => 0,
            Access::Take => 1,
            Access::Exclusive => 2,
            Access::Shared => {
                let table = self.frozen.reads(self.module)?;
                let global = self.module.declare_data_in_func(table, self.fb.func);
                let table = self.fb.ins().symbol_value(I64, global);
                let stride = self.constant(u64::from(stride));
                let token = self.constant(u64::from(index.is_none()));
                let at = index.unwrap_or_else(|| self.constant(0));
                return self.runtime_value(Runtime::CheckedRead, &[table, base, at, count, stride, token]);
            }
        };
        let mode = self.constant(mode);
        match index {
            Some(index) => self.runtime_value(Runtime::CheckedArrayRange, &[base, index, count, mode]),
            None => self.runtime_value(Runtime::CheckedCell, &[base, count, mode]),
        }
    }

    fn allocation_range(&mut self, base: Value, index: Value, count: Value, stride: u32, access: Access) -> Result<Value> {
        let address = self.offset(base, index, stride);
        if self.check_allocations {
            let expected = self.checked_access(base, Some(index), count, stride, access)?;
            let different = self.fb.ins().icmp(super::IntCC::NotEqual, address, expected);
            self.fb.ins().trapnz(different, TRAP);
        }
        Ok(address)
    }

    // Every use here reads the old value of a checked, initialized
    // cell. A replacement may need none of it, a take just its tag.
    // The caller preserves the range check and the store or move.
    fn initialized_cell(&mut self, address: Value, element: Ty) -> Result<Vec<Value>> {
        if !self.choices.payloads || self.check_allocations {
            return self.load_typed(address, element);
        }
        let values = self.load_cells(address, element, super::MemFlagsData::new().with_notrap())?;
        if self.loops.measure {
            self.accessible_cells += values.len();
        }
        Ok(values)
    }

    fn allocation_access(&mut self, op: StorageOp, receiver: &Expr, index: &Expr, value: Option<&Expr>, buffer: u32) -> Result<Vec<Value>> {
        use StorageOp::*;
        let base = if op == ReleaseAllocation { self.one(receiver)? } else { self.handle(receiver)? };
        let index = self.one(index)?;
        let element = self.buffer_element(buffer)?;
        let stride = self.layout.storage(element)?.size;
        let operand = || value.ok_or_else(|| error("missing allocation operand"));
        let one = self.constant(1);
        match op {
            ReleaseAllocation => {
                if self.check_allocations {
                    let stride = self.constant(u64::from(stride));
                    self.runtime(Runtime::CheckedReleaseArray, &[base, index, stride])?;
                } else if self.loops.empty_allocations && (stride == 0 || self.literal_word(index) == Some(0)) {
                    // The zero-byte release neither accesses its sentinel
                    // nor decrements live bytes. Both inputs were evaluated.
                    self.loops.empty_releases += 1;
                } else {
                    let bytes = self.fb.ins().imul_imm_s(index, i64::from(stride));
                    self.runtime(Runtime::ReleaseBytes, &[base, bytes])?;
                }
            }
            GetUnchecked | TakeUnchecked => {
                let mode = if op == TakeUnchecked { Access::Take } else { Access::Shared };
                let address = self.allocation_range(base, index, one, stride, mode)?;
                let values = self.initialized_cell(address, element)?;
                if self.choices.payloads && !self.check_allocations
                    && values.len() > 1 && op == TakeUnchecked && self.takes.len() < 8
                {
                    self.takes.push(super::super::regions::payload::Take {
                        handle: base, address, last: *values.last().unwrap(),
                    });
                }
                return Ok(values);
            }
            RefUnchecked | MutUnchecked => {
                let access = if op == RefUnchecked { Access::Shared } else { Access::Exclusive };
                return Ok(vec![self.allocation_range(base, index, one, stride, access)?]);
            }
            InitUnchecked | ReplaceUnchecked => {
                let value = operand()?;
                // An initialized local cannot overlap the vacant cell.
                // Copy it in storage order without materializing all its
                // words at once. Preserve operand evaluation before any
                // checked transition and before overwriting a live value.
                if op == InitUnchecked && !self.check_allocations
                    && let Logical::ReadPlace(place) | Logical::Move { place, .. } = &value.kind
                    && !place.pointer && place.projections.is_empty()
                    && value.ty == element && self.large(element)?
                {
                    let address = self.allocation_range(base, index, one, stride, Access::Init)?;
                    self.store_value(address, value)?;
                    return Ok(Vec::new());
                }
                let payload = self.abi_lanes(value)?;
                let mode = if op == InitUnchecked { Access::Init } else { Access::Exclusive };
                let address = self.allocation_range(base, index, one, stride, mode)?;
                let previous = if op == ReplaceUnchecked { self.initialized_cell(address, element)? } else { Vec::new() };
                if op == InitUnchecked && self.pairs.store_pairs {
                    self.initialize_cell(address, element, &payload)?;
                } else {
                    self.store_typed(address, element, &payload)?;
                }
                return Ok(previous);
            }
            SliceUnchecked => {
                let end = self.one(operand()?)?;
                let length = self.fb.ins().isub(end, index);
                // The same operation lowers both kinds of slice. The
                // checked argument retains the requested permission.
                let access = if matches!(receiver.ty, Ty::Borrow { mutable: false, .. }) {
                    Access::Shared
                } else {
                    Access::Exclusive
                };
                return Ok(vec![self.allocation_range(base, index, length, stride, access)?, length]);
            }
            DiscardRangeUnchecked => {
                let end = self.one(operand()?)?;
                if self.check_allocations {
                    let length = self.fb.ins().isub(end, index);
                    self.allocation_range(base, index, length, stride, Access::Take)?;
                }
            }
            TakePrefixUnchecked => {
                if self.check_allocations {
                    let zero = self.constant(0);
                    self.allocation_range(base, zero, index, stride, Access::Take)?;
                }
            }
            MovePrefixUnchecked | CopyIntoUnchecked => {
                let zero = self.constant(0);
                let (destination, at) = if op == MovePrefixUnchecked {
                    (self.handle(operand()?)?, zero)
                } else {
                    let Logical::Aggregate(parts) = &operand()?.kind else { return Err(error("missing copy destination")); };
                    let [target, at] = parts.as_slice() else { return Err(error("missing copy offset")); };
                    let target = self.handle(target)?;
                    let at = self.one(at)?;
                    (target, at)
                };
                let bytes = self.fb.ins().imul_imm_s(index, i64::from(stride));
                let destination = self.allocation_range(destination, at, index, stride, Access::Init)?;
                let mode = if op == MovePrefixUnchecked { Access::Take } else { Access::Shared };
                let source = self.allocation_range(base, zero, index, stride, mode)?;
                self.runtime(Runtime::CopySlice, &[destination, source, bytes])?;
            }
            InitSliceUnchecked => {
                let (source, length) = self.slice(operand()?)?;
                let destination = self.allocation_range(base, index, length, stride, Access::Init)?;
                let bytes = self.fb.ins().imul_imm_s(length, i64::from(stride));
                self.runtime(Runtime::CopySlice, &[destination, source, bytes])?;
            }
            FillUnchecked => {
                let lanes = self.abi_lanes(operand()?)?;
                let value = self.scratch(element)?;
                self.store_typed(value, element, &lanes)?;
                if self.check_allocations {
                    let zero = self.constant(0);
                    let mode = self.constant(0);
                    self.runtime_value(Runtime::CheckedArrayRange, &[base, zero, index, mode])?;
                }
                // The proved range lies in the original allocation, so its
                // byte count fits. Use the runtime's byte-fill path when
                // every byte of the complete representation is identical.
                let (count, width) = if self.pairs.compact && stride > 1
                    && let Some((bytes, bits)) = self.constant_word(self.layout.storage(element)?.as_ref(), &lanes)
                    && (0..bytes).all(|i| bits >> (8 * i) & 255 == bits & 255)
                {
                    self.pairs.packed += 1;
                    if self.loops.measure {
                        self.pairs.record(format_args!("byte-fill({bytes})"));
                    }
                    (self.fb.ins().imul_imm_s(index, i64::from(bytes)), one)
                } else {
                    (index, self.constant(u64::from(stride)))
                };
                self.runtime(Runtime::FillArray, &[base, count, width, value])?;
            }
            ReadWordUnchecked | InitWordUnchecked => {
                if op == ReadWordUnchecked {
                    let temp = self.scratch(Ty::U64)?;
                    let bytes = self.one(operand()?)?;
                    let address = self.allocation_range(base, index, bytes, 1, Access::Shared)?;
                    let zero = self.constant(0);
                    self.store_typed(temp, Ty::U64, &[zero])?;
                    self.runtime(Runtime::CopySlice, &[temp, address, bytes])?;
                    return Ok(vec![self.load_word(temp)]);
                }
                let lanes = self.abi_lanes(operand()?)?;
                let [word, count] = lanes.as_slice() else { return Err(error("expected a word and count")); };
                let address = self.allocation_range(base, index, *count, 1, Access::Init)?;
                if cfg!(target_endian = "little") {
                    self.store_word_prefix(address, *word, *count);
                    return Ok(Vec::new());
                }
                let temp = self.scratch(Ty::U64)?;
                self.store_typed(temp, Ty::U64, &[*word])?;
                self.runtime(Runtime::CopySlice, &[address, temp, *count])?;
            }
        }
        Ok(Vec::new())
    }

    pub(super) fn storage(
        &mut self,
        op: StorageOp,
        receiver: &Expr,
        index: &Expr,
        value: Option<&Expr>,
        buffer: u32,
    ) -> Result<Vec<Value>> {
        if !self.is_direct(buffer)? {
            return Err(error(ALLOCATION_REQUIRED));
        }
        self.allocation_access(op, receiver, index, value, buffer)
    }
}
