//! Fault injection for downstream consumers of the public Write interface.
use beancount_importer_rust::{
    model::transaction::Transaction, runtime::writer::beancount_writer::BeancountWriter,
};
use std::{
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
    time::Duration,
};

struct Unsteady<W> {
    inner: W,
    step: usize,
    fail_flush: bool,
}

impl<W: Write> Write for Unsteady<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.step += 1;
        if self.step.is_multiple_of(7) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.inner
            .write(&data[..data.len().min(1 + self.step % 31)])
    }
    fn flush(&mut self) -> io::Result<()> {
        if self.fail_flush {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.inner.flush()
    }
}

#[test]
fn slow_tcp_consumer_gets_exact_bytes_and_flush_timeout_is_not_success() {
    let writer = BeancountWriter::new(Default::default());
    let tx = Transaction::new(
        chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        "账单 \"分录\"",
    );
    // Cross several 64 KiB output blocks and exercise the final short block.
    let rows = vec![tx; 3500];
    let mut expected = Vec::new();
    writer.write(&rows, &mut expected).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (mut reader, _) = listener.accept().unwrap();
    reader
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let consumer = thread::spawn(move || {
        let mut result = Vec::new();
        let mut block = [0; 479];
        loop {
            let n = reader.read(&mut block).unwrap();
            if n == 0 {
                return result;
            }
            result.extend_from_slice(&block[..n]);
            if result.len() % 5 == 0 {
                thread::sleep(Duration::from_millis(2));
            }
        }
    });
    writer
        .write(
            &rows,
            &mut Unsteady {
                inner: stream,
                step: 0,
                fail_flush: false,
            },
        )
        .unwrap();
    assert_eq!(consumer.join().unwrap(), expected);
    let mut stalled = Unsteady {
        inner: io::sink(),
        step: 0,
        fail_flush: true,
    };
    assert_eq!(
        writer.write(&rows, &mut stalled).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
}

#[test]
fn partial_write_followed_by_disconnect_or_zero_progress_fails() {
    struct Dropped {
        left: usize,
        disconnect: bool,
    }
    impl Write for Dropped {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if self.left == 0 && self.disconnect {
                return Err(io::ErrorKind::ConnectionReset.into());
            }
            let n = self.left.min(data.len());
            self.left -= n;
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let writer = BeancountWriter::new(Default::default());
    let tx = Transaction::new(chrono::NaiveDate::from_ymd_opt(2026, 2, 1).unwrap(), "test");
    for (disconnect, error) in [
        (true, io::ErrorKind::ConnectionReset),
        (false, io::ErrorKind::WriteZero),
    ] {
        let mut sink = Dropped {
            left: 13,
            disconnect,
        };
        assert_eq!(
            writer
                .write(std::slice::from_ref(&tx), &mut sink)
                .unwrap_err()
                .kind(),
            error
        );
        assert_eq!(sink.left, 0);
    }
}
