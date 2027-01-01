//! Minimal deterministic adapter. In --hold mode, evaluate #1 returns only
//! after #2 is expanded. Other runs respond immediately for manual UI checks.
use std::io::{self, BufRead, Read, Write};

fn number(req: &str, key: &str) -> usize {
    req.split_once(&format!(r#""{key}":"#))
        .unwrap()
        .1
        .split([',', '}'])
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

fn reply(id: usize, cmd: &str, body: &str) -> String {
    format!(
        r#""type":"response","request_seq":{id},"command":"{cmd}","success":true,"body":{body}"#
    )
}

fn result(n: usize) -> String {
    format!(r#"{{"result":"sample-{n}","variablesReference":{n}}}"#)
}

fn main() {
    let hold = std::env::args().any(|a| a == "--hold");
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut seq = 0;
    let mut send = |message: String| {
        seq += 1;
        let json = format!(r#"{{"seq":{seq},{message}}}"#);
        write!(output, "Content-Length: {}\r\n\r\n{}", json.len(), json).unwrap();
        output.flush().unwrap();
    };
    let mut first = None;
    let mut obsolete = None;
    let mut n = 0;
    loop {
        let mut header = String::new();
        if input.read_line(&mut header).unwrap() == 0 {
            return;
        }
        let bytes = header
            .strip_prefix("Content-Length: ")
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let mut data = vec![0; bytes];
        input.read_line(&mut header).unwrap();
        input.read_exact(&mut data).unwrap();
        let req = std::str::from_utf8(&data).unwrap();
        let id = number(req, "seq");
        let cmd = req
            .split_once("\"command\":\"")
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap();
        let body:String=match cmd {
            "initialize"=>r#"{"supportsConfigurationDoneRequest":true}"#.into(),
            "threads"=>r#"{"threads":[{"id":5,"name":"worker"}]}"#.into(),
            "stackTrace"=>r#"{"stackFrames":[{"id":42,"name":"inner","line":1,"column":1},{"id":43,"name":"outer","line":2,"column":1}],"totalFrames":2}"#.into(),
            "scopes"=>r#"{"scopes":[]}"#.into(),
            "evaluate" if req.contains(r#""expression":"waiting""#)=>{
                obsolete=Some(id);
                send(r#""type":"event","event":"output","body":{"output":"holding old name\n"}"#.into());
                continue;
            }
            "evaluate"=>{
                if hold {
                    assert!(req.contains(r#""expression":"record""#)||req.contains(r#""expression":"updated""#));
                }
                n+=1;
                if hold && n==1 {first=Some(id);continue;}
                result(n)
            }
            "variables"=>{
                let k=number(req,"variablesReference");
                format!(r#"{{"variables":[{{"name":"field","value":"child-{k}","variablesReference":0}}]}}"#)
            }
            _=>"{}".into(),
        };
        send(reply(id, cmd, &body));
        match cmd {
            "launch"=>send(r#""type":"event","event":"initialized","body":{}"#.into()),
            "configurationDone"=>send(r#""type":"event","event":"stopped","body":{"reason":"entry","threadId":5,"allThreadsStopped":true}"#.into()),
            "disconnect"=>return,
            "variables"=>if let Some(old)=first.take(){
                send(reply(old,"evaluate",&result(1)));
            },
            "evaluate"=>if let Some(old)=obsolete.take(){
                send(reply(old,"evaluate",&result(999)));
                send(r#""type":"event","event":"output","body":{"output":"sent old value\n"}"#.into());
            },
            _=>{}
        }
    }
}
