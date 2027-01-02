//! 为公共写出接口模拟短写、中断、超时和断连。回环连接只用于制造慢速读取，
//! 不需要外部服务。已写出的前缀无法撤回，测试同时防止重复发送和悄悄丢失尾部。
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
    /// 模拟一次只能接收少量字节且可能中断的下游。
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.step += 1;
        if self.step.is_multiple_of(7) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.inner
            .write(&data[..data.len().min(1 + self.step % 31)])
    }
    /// 独立模拟最终刷新超时，防止把正文已发送误判为全部成功。
    fn flush(&mut self) -> io::Result<()> {
        if self.fail_flush {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.inner.flush()
    }
}

/// 通过本机回环连接慢速读取，核对完整字节并验证最终刷新失败会向上传递。
#[test]
fn slow_tcp_consumer_gets_exact_bytes_and_flush_timeout_is_not_success() {
    let writer = BeancountWriter::new(Default::default());
    let tx = Transaction::new(
        chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        "账单 \"分录\"",
    );
    // 让数据跨过多个 64 KiB 块，并留下一个不满整块的尾部。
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

/// 下游接收一部分后断连或不再前进时，写出器必须结束并报告失败。
#[test]
fn partial_write_followed_by_disconnect_or_zero_progress_fails() {
    struct Dropped {
        left: usize,
        disconnect: bool,
    }
    impl Write for Dropped {
        /// 先接收前缀，随后按用例模拟连接重置或零字节写入。
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if self.left == 0 && self.disconnect {
                return Err(io::ErrorKind::ConnectionReset.into());
            }
            let n = self.left.min(data.len());
            self.left -= n;
            Ok(n)
        }
        /// 此处不制造刷新故障，便于确认错误来自写入本身。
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
