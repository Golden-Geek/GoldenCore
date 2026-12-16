/// Exports one typed decision using the Golden core Wasm ABI.
#[macro_export]
macro_rules! golden_wasm_guest {
    ($contract:path, $handle:ident $(,)?) => {
        mod golden_guest_exports {
            use std::cell::RefCell;
            use $contract as contract;

            thread_local! {
                static INPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
                static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
            }

            #[unsafe(no_mangle)]
            extern "C" fn alloc(length: u32) -> u32 {
                assert!(length <= 1024 * 1024, "Wasm input exceeds 1 MiB");
                INPUT.with_borrow_mut(|bytes| {
                    bytes.resize(length as usize, 0);
                    bytes.as_mut_ptr() as u32
                })
            }

            #[unsafe(no_mangle)]
            extern "C" fn run(pointer: u32, length: u32) -> u64 {
                let input = INPUT.with_borrow(|bytes| {
                    assert_eq!(pointer, bytes.as_ptr() as u32);
                    assert_eq!(length as usize, bytes.len());
                    contract::decode(bytes)
                });
                let output = contract::encode(super::$handle(input));
                assert!(output.len() <= 1024 * 1024, "Wasm output exceeds 1 MiB");
                OUTPUT.with_borrow_mut(|bytes| {
                    *bytes = output;
                    ((bytes.as_ptr() as u64) << 32) | bytes.len() as u64
                })
            }
        }
    };
}

fn decode_json<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> T {
    serde_json::from_slice(bytes).expect("invalid structured input")
}

fn encode_json<T: serde::Serialize>(value: &T) -> Vec<u8> {
    let value = serde_json::to_value(value).expect("invalid structured output");
    canonical_json::encode(&value).expect("structured output exceeds canonical JSON bounds")
}

trait Number: Sized {
    const BYTES: usize;
    fn read(bytes: &[u8]) -> Self;
    fn write(self, bytes: &mut Vec<u8>);
}

macro_rules! numeric {
    ($($type:ty),+) => {$(
        impl Number for $type {
            const BYTES: usize = size_of::<Self>();

            fn read(bytes: &[u8]) -> Self {
                Self::from_le_bytes(bytes.try_into().expect("checked element width"))
            }

            fn write(self, bytes: &mut Vec<u8>) {
                bytes.extend(self.to_le_bytes());
            }
        }
    )+};
}

numeric!(i32, u32, f64);

fn decode_packed<T: Number>(bytes: &[u8], min: u32, max: u32) -> Vec<T> {
    let values = bytes.chunks_exact(T::BYTES);
    assert!(values.remainder().is_empty(), "partial packed element");
    assert!(
        (min as usize..=max as usize).contains(&values.len()),
        "invalid packed input count"
    );
    values.map(T::read).collect()
}

fn encode_packed<T: Number>(values: Vec<T>, min: u32, max: u32) -> Vec<u8> {
    assert!(
        (min as usize..=max as usize).contains(&values.len()),
        "invalid packed output count"
    );
    let mut output = Vec::with_capacity(values.len() * T::BYTES);
    for value in values {
        value.write(&mut output);
    }
    output
}
