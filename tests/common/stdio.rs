//! A synchronous MCP client. The server stays in the caller's process group
//! so the window timeout terminates both ends of the connection together.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdout, Command, Stdio};

pub struct Client(Child, BufReader<ChildStdout>);
impl Client {
    pub fn start(c: &mut Command) -> Self {
        let mut child = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        assert_eq!(
            unsafe { libc::getpgid(child.id() as i32) },
            unsafe { libc::getpgrp() },
            "MCP escaped the test process group"
        );
        let out = BufReader::new(child.stdout.take().unwrap());
        Self(child, out)
    }
    pub fn request(&mut self, method: &str, params: Value) -> Value {
        writeln!(
            self.0.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
        )
        .unwrap();
        let mut s = String::new();
        self.1.read_line(&mut s).unwrap();
        let mut reply: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(reply["id"], 1);
        reply["result"].take()
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let status = self.0.wait().unwrap();
        if !std::thread::panicking() {
            assert!(status.success(), "MCP server exited with {status}");
        }
    }
}
