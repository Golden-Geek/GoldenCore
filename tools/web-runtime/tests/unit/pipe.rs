use super::*;
use golden_video::web::MAX_RECORD_BYTES;

#[test]
fn bounded_records_handle_multiple_chunks_and_stop_at_newlines() {
    let mut input = BufReader::with_capacity(2, &b"12345\n6\n"[..]);
    let mut row = Vec::new();
    assert!(read_record(&mut input, &mut row).unwrap());
    assert_eq!(&row, b"12345");
    row.clear();
    assert!(read_record(&mut input, &mut row).unwrap());
    assert_eq!(&row, b"6");
    row.clear();
    assert!(!read_record(&mut input, &mut row).unwrap());
}

#[test]
fn truncated_or_oversize_pipe_records_are_rejected() {
    let mut row = Vec::new();
    assert_eq!(
        read_record(&mut &b"{"[..], &mut row).unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
    row.clear();
    let payload = vec![b'x'; MAX_RECORD_BYTES + 1];
    assert_eq!(
        read_record(&mut payload.as_slice(), &mut row).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}
