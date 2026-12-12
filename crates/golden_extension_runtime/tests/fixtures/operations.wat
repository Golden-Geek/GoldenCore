(module
    (memory (export "memory") 1)
    (data (i32.const 0) "invalid")

    (func (export "golden_alloc") (param i32) (result i32)
        i32.const 128)

    (func (export "echo") (param $ptr i32) (param $len i32) (result i64)
        local.get $ptr
        i64.extend_i32_u
        i64.const 32
        i64.shl
        local.get $len
        i64.extend_i32_u
        i64.or)

    (func (export "spin") (param i32 i32) (result i64)
        (loop $again (br $again))
        unreachable)

    (func (export "grow") (param i32 i32) (result i64)
        i32.const 256
        memory.grow
        drop
        i64.const 0)

    (func (export "oversize") (param i32 i32) (result i64)
        i64.const 1048577)

    (func (export "out_of_bounds") (param i32 i32) (result i64)
        i64.const 0xffffffff00000001)

    (func (export "invalid_json") (param i32 i32) (result i64)
        i64.const 7))
